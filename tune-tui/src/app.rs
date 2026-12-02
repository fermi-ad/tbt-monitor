use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

use crate::{
    data::{CapturedShot, CurrentOrbit, MAX_SHOTS, Page, SLOTS, SavedPage, Shot, TurnRange},
    ioc::{self, CaptureView, Ioc, RecentQuery, Replay, Waveforms},
    prefs::{PlaneChoice, Preferences, Screen, View},
};

#[derive(Clone)]
enum Query {
    Recent(RecentQuery, Option<String>),
    Saved(Option<Value>),
    Capture(CapturedShot, TurnRange),
    Orbit,
    Spec,
    StartRefit(RefitJob, Option<Arc<Value>>),
    PollRefit(String, RefitJob),
}

#[derive(Clone)]
struct RefitJob {
    shot: CapturedShot,
    range: TurnRange,
    waveforms: Waveforms,
}

enum Update {
    Recent(RecentQuery, Option<Page>),
    Saved(SavedPage),
    Capture(TurnRange, Box<CaptureView>),
    Orbit(CurrentOrbit),
    Spec(Value),
    Refit(RefitJob, Replay),
}

enum RefitState {
    Requested(RefitJob, Option<Arc<Value>>),
    Running(String, RefitJob, Instant),
}

impl Query {
    fn run(self, ioc: &Ioc) -> Result<Update> {
        match self {
            Self::Recent(query, known) => Ok(Update::Recent(query, ioc.recent(query, known)?)),
            Self::Saved(before) => Ok(Update::Saved(ioc.saved(before)?)),
            Self::Capture(shot, range) => {
                Ok(Update::Capture(range, Box::new(ioc.capture(&shot, range)?)))
            }
            Self::Orbit => Ok(Update::Orbit(ioc.orbit()?)),
            Self::Spec => Ok(Update::Spec(ioc.spec()?)),
            Self::StartRefit(job, spec) => {
                let replay = ioc.start_refit(&job.shot.id, job.shot.generation, job.range, spec)?;
                Ok(Update::Refit(job, replay))
            }
            Self::PollRefit(token, job) => Ok(Update::Refit(job, ioc.poll_refit(&token)?)),
        }
    }
}

struct Worker {
    jobs: mpsc::Sender<(u64, Query)>,
    results: mpsc::Receiver<(u64, Result<Update>)>,
}

impl Worker {
    fn new(ioc: Ioc) -> Result<Self> {
        let (send_job, jobs) = mpsc::channel::<(u64, Query)>();
        let (send_result, results) = mpsc::channel();
        thread::Builder::new()
            .name("tune-ioc".to_owned())
            .spawn(move || {
                while let Ok((epoch, request)) = jobs.recv() {
                    if send_result.send((epoch, request.run(&ioc))).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs: send_job,
            results,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputField {
    Range,
    Depth,
}

pub struct Edit {
    field: InputField,
    pub text: String,
    pub error: Option<String>,
}

impl Edit {
    pub fn prompt(&self) -> &'static str {
        match self.field {
            InputField::Range => "Enter one turn or start–end (2–1,000)",
            InputField::Depth => "Enter history depth (1–200)",
        }
    }
}

pub struct App {
    pub endpoint: String,
    pub prefs: Preferences,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub edit: Option<Edit>,
    pub paused: bool,
    pub full_spill: bool,
    pub endpoint_values: bool,
    pub orbit_slot: usize,
    pub live: Option<(RecentQuery, Page)>,
    pub live_index: usize,
    pub saved: Option<SavedPage>,
    pub saved_index: usize,
    pub capture: Option<(TurnRange, CaptureView)>,
    pub refitted: Option<(TurnRange, CaptureView)>,
    pub show_refitted: bool,
    pub current_orbit: Option<CurrentOrbit>,
    pub spec: Option<Value>,
    pub spec_scroll: u16,
    pub refit_threshold: Option<f64>,
    prefs_file: Option<PathBuf>,
    cursors: Vec<Option<Value>>,
    page_index: usize,
    loaded_index: Option<usize>,
    refit: Option<RefitState>,
    refit_started: Option<Instant>,
    worker: Worker,
    outstanding: bool,
    epoch: u64,
    next_poll: Instant,
}

impl App {
    pub fn new(
        ioc: Ioc,
        endpoint: String,
        prefs: Preferences,
        prefs_file: Option<PathBuf>,
        refit_threshold: Option<f64>,
        notice: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            endpoint,
            prefs,
            notice,
            refit_threshold,
            prefs_file,
            worker: Worker::new(ioc)?,
            error: None,
            edit: None,
            paused: false,
            full_spill: false,
            endpoint_values: false,
            orbit_slot: 0,
            live: None,
            live_index: 0,
            saved: None,
            saved_index: 0,
            capture: None,
            refitted: None,
            show_refitted: false,
            current_orbit: None,
            spec: None,
            spec_scroll: 0,
            cursors: vec![None],
            page_index: 0,
            loaded_index: None,
            refit: None,
            refit_started: None,
            outstanding: false,
            epoch: 0,
            next_poll: Instant::now(),
        })
    }

    pub fn refit_in_progress(&self) -> bool {
        self.refit.is_some()
    }

    pub fn selected_live(&self) -> Option<&Shot> {
        self.live.as_ref()?.1.shots.get(self.live_index)
    }

    pub fn live_orbit_is_current(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|(query, _)| query.range == self.prefs.range)
    }

    pub fn selected_saved(&self) -> Option<&CapturedShot> {
        (self.loaded_index == Some(self.page_index)).then_some(())?;
        self.saved.as_ref()?.entries.get(self.saved_index)
    }

    pub fn saved_page_number(&self) -> usize {
        self.page_index + 1
    }

    pub fn visible_capture(&self) -> Option<&CaptureView> {
        let (range, view) = if self.show_refitted {
            self.refitted.as_ref()?
        } else {
            self.capture.as_ref()?
        };
        (*range == self.prefs.range).then_some(view)
    }

    fn recent_query(&self) -> RecentQuery {
        RecentQuery {
            range: self.prefs.range,
            depth: self.prefs.depth,
        }
    }

    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.next_poll = Instant::now();
        self.error = None;
    }

    fn abandon_refit(&mut self) {
        self.refit = None;
        self.refit_started = None;
        self.refitted = None;
        self.show_refitted = false;
    }

    fn range(&mut self, range: TurnRange) {
        if self.prefs.range != range {
            self.prefs.range = range;
            self.abandon_refit();
            self.invalidate();
        }
    }

    fn screen(&mut self, screen: Screen) {
        if self.prefs.screen != screen {
            self.prefs.screen = screen;
            self.abandon_refit();
            self.notice = None;
            self.invalidate();
        }
    }

    fn refresh(&mut self) {
        self.invalidate();
        match self.prefs.screen {
            Screen::Live => {
                if !self.paused {
                    self.live = None;
                }
            }
            Screen::Saved => {
                self.loaded_index = None;
                self.capture = None;
                self.abandon_refit();
            }
            _ => {}
        }
    }

    fn desired(&self, now: Instant) -> Option<Query> {
        match self.prefs.screen {
            Screen::Live => {
                let query = self.recent_query();
                let known = self
                    .live
                    .as_ref()
                    .filter(|(existing, _)| *existing == query)
                    .map(|(_, page)| page.revision.clone());
                if self.paused && known.is_some() {
                    return None;
                }
                Some(Query::Recent(query, known))
            }
            Screen::Saved => {
                if let Some(refit) = &self.refit {
                    return match refit {
                        RefitState::Requested(job, spec) => {
                            Some(Query::StartRefit(job.clone(), spec.clone()))
                        }
                        RefitState::Running(token, job, due) if now >= *due => {
                            Some(Query::PollRefit(token.clone(), job.clone()))
                        }
                        RefitState::Running(..) => None,
                    };
                }
                if self.loaded_index != Some(self.page_index) {
                    return Some(Query::Saved(self.cursors[self.page_index].clone()));
                }
                let selected = self.selected_saved()?;
                let range = self.prefs.range;
                let loaded = self.capture.as_ref().is_some_and(|(cached_range, view)| {
                    *cached_range == range
                        && view.capture.acquisition_id == selected.id
                        && view.capture.generation == selected.generation
                });
                (!loaded).then(|| Query::Capture(selected.clone(), range))
            }
            Screen::Orbit => Some(Query::Orbit),
            Screen::Spec => Some(Query::Spec),
        }
    }

    pub fn tick(&mut self, now: Instant) -> Result<bool> {
        let mut redraw = false;
        if let Ok((epoch, result)) = self.worker.results.try_recv() {
            self.outstanding = false;
            if epoch == self.epoch {
                self.receive(result, now);
                redraw = true;
            }
        }
        if self
            .refit_started
            .is_some_and(|started| now.duration_since(started) > Duration::from_secs(120))
        {
            self.refit = None;
            self.refit_started = None;
            self.error = Some("Refit did not finish within two minutes".to_owned());
            self.epoch = self.epoch.wrapping_add(1);
            redraw = true;
        }
        if !self.outstanding
            && now >= self.next_poll
            && let Some(query) = self.desired(now)
        {
            self.worker.jobs.send((self.epoch, query))?;
            self.outstanding = true;
        }
        Ok(redraw)
    }

    fn receive(&mut self, result: Result<Update>, now: Instant) {
        match result {
            Ok(update) => {
                self.error = None;
                let delay = self.update(update, now);
                self.next_poll = now + delay;
            }
            Err(error) => {
                // Retry idempotent token polling after a transport outage. A failed
                // request without a token is deliberately left for the operator.
                if matches!(self.refit, Some(RefitState::Requested(..))) {
                    self.refit = None;
                    self.refit_started = None;
                }
                self.error = Some(format!("{error:#}"));
                self.next_poll = now + Duration::from_secs(2);
            }
        }
    }

    fn update(&mut self, update: Update, now: Instant) -> Duration {
        match update {
            Update::Recent(query, page) => {
                if let Some(page) = page {
                    match (&mut self.live, self.paused) {
                        (Some((existing, held)), true) => {
                            let expired = held.update_held_orbits(&page);
                            *existing = query;
                            if expired > 0 {
                                self.notice = Some(format!(
                                    "{expired} held shots expired from the orbit history"
                                ));
                            }
                        }
                        _ => {
                            self.live_index = page.shots.len().saturating_sub(1);
                            self.live = Some((query, page));
                        }
                    }
                }
                Duration::from_secs(2)
            }
            Update::Saved(page) => {
                self.saved_index = self.saved_index.min(page.entries.len().saturating_sub(1));
                self.loaded_index = Some(self.page_index);
                self.saved = Some(page);
                Duration::ZERO
            }
            Update::Capture(range, capture) => {
                self.capture = Some((range, *capture));
                self.refitted = None;
                self.show_refitted = false;
                Duration::ZERO
            }
            Update::Orbit(reading) => {
                self.current_orbit = Some(reading);
                Duration::from_secs(2)
            }
            Update::Spec(spec) => {
                self.spec = Some(spec);
                Duration::from_secs(8)
            }
            Update::Refit(job, Replay::Pending(token)) => {
                self.refit = Some(RefitState::Running(
                    token,
                    job,
                    now + Duration::from_millis(600),
                ));
                Duration::ZERO
            }
            Update::Refit(job, Replay::Done(raw)) => {
                self.refit = None;
                self.refit_started = None;
                match Ioc::refit_view(raw, &job.shot, job.range, job.waveforms) {
                    Ok(view) => {
                        self.refitted = Some((job.range, view));
                        self.show_refitted = true;
                        self.notice = Some(
                            "Refit ready. f switches between recorded and refitted results."
                                .to_owned(),
                        );
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
                Duration::ZERO
            }
        }
    }

    fn pause(&mut self) {
        if self.live.is_some() {
            self.paused = !self.paused;
            if !self.paused {
                if let Some((_, page)) = &self.live {
                    self.live_index = page.shots.len().saturating_sub(1);
                }
                self.notice = None;
            }
            self.invalidate();
        }
    }

    fn step_shot(&mut self, step: isize) {
        match self.prefs.screen {
            Screen::Live => {
                let Some((_, page)) = &self.live else { return };
                if !page.shots.is_empty() {
                    self.paused = true;
                    self.live_index = self
                        .live_index
                        .saturating_add_signed(step)
                        .min(page.shots.len() - 1);
                    self.invalidate();
                }
            }
            Screen::Saved => {
                let Some(page) = &self.saved else { return };
                let next = self
                    .saved_index
                    .saturating_add_signed(step)
                    .min(page.entries.len().saturating_sub(1));
                if self.saved_index != next && self.loaded_index == Some(self.page_index) {
                    self.saved_index = next;
                    self.capture = None;
                    self.abandon_refit();
                    self.invalidate();
                }
            }
            _ => {}
        }
    }

    fn saved_pager(&mut self, advance: bool) {
        if self.loaded_index != Some(self.page_index) {
            return;
        }
        if advance {
            let Some(next) = self.saved.as_ref().and_then(|page| page.next.clone()) else {
                return;
            };
            self.cursors.truncate(self.page_index + 1);
            self.cursors.push(Some(next));
            self.page_index += 1;
        } else if self.page_index > 0 {
            self.page_index -= 1;
        } else {
            return;
        }
        self.saved_index = 0;
        self.capture = None;
        self.abandon_refit();
        self.invalidate();
    }

    fn request_refit(&mut self, restart: bool) -> Result<()> {
        if !restart && self.refitted.is_some() {
            self.show_refitted = !self.show_refitted;
            return Ok(());
        }
        ensure!(!self.refit_in_progress(), "A refit is already running");
        let Some(shot) = self.selected_saved().cloned() else {
            return Ok(());
        };
        let Some((range, capture)) = &self.capture else {
            return Ok(());
        };
        ensure!(*range == self.prefs.range, "Wait for the saved capture");
        ensure!(
            capture.waveforms.available(),
            "Recorded only. No waveforms are retained for this generation."
        );
        let spec = self
            .refit_threshold
            .map(|threshold| ioc::private_threshold(&capture.capture.effective_spec, threshold))
            .transpose()?;
        self.notice = None;
        self.refit = Some(RefitState::Requested(
            RefitJob {
                shot,
                range: *range,
                waveforms: capture.waveforms.clone(),
            },
            spec,
        ));
        self.refit_started = Some(Instant::now());
        self.invalidate();
        Ok(())
    }

    fn start_edit(&mut self, field: InputField) {
        self.edit = Some(Edit {
            field,
            text: String::new(),
            error: None,
        });
    }

    fn key_edit(&mut self, key: KeyEvent) {
        let Some(mut edit) = self.edit.take() else {
            return;
        };
        match key.code {
            KeyCode::Esc => return,
            KeyCode::Enter => {
                let result = match edit.field {
                    InputField::Range => {
                        TurnRange::parse(&edit.text).map(|range| self.range(range))
                    }
                    InputField::Depth => edit
                        .text
                        .trim()
                        .parse::<usize>()
                        .map_err(anyhow::Error::from)
                        .and_then(|depth| {
                            ensure!(
                                (1..=MAX_SHOTS).contains(&depth),
                                "Use a depth of 1–{MAX_SHOTS}"
                            );
                            self.prefs.depth = depth;
                            self.paused = false;
                            self.invalidate();
                            Ok(())
                        }),
                };
                match result {
                    Ok(()) => return,
                    Err(error) => edit.error = Some(error.to_string()),
                }
            }
            KeyCode::Backspace => {
                edit.text.pop();
                edit.error = None;
            }
            KeyCode::Char(c)
                if edit.text.len() < 16 && (c.is_ascii_digit() || matches!(c, '-' | '–' | ' ')) =>
            {
                edit.text.push(c);
                edit.error = None;
            }
            _ => {}
        }
        self.edit = Some(edit);
    }

    /// Return false to leave the terminal.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if self.edit.is_some() {
            self.key_edit(key);
            return true;
        }
        let plotting = matches!(self.prefs.screen, Screen::Live | Screen::Saved);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return false,
            KeyCode::F(1) | KeyCode::Char('l') => self.screen(Screen::Live),
            KeyCode::F(2) | KeyCode::Char('a') => self.screen(Screen::Saved),
            KeyCode::F(3) | KeyCode::Char('o') => self.screen(Screen::Orbit),
            KeyCode::F(4) | KeyCode::Char('i') => self.screen(Screen::Spec),
            KeyCode::F(5) => self.refresh(),
            KeyCode::Tab => self.screen(match self.prefs.screen {
                Screen::Live => Screen::Saved,
                Screen::Saved => Screen::Orbit,
                Screen::Orbit => Screen::Spec,
                Screen::Spec => Screen::Live,
            }),
            KeyCode::Char('1') if plotting => self.prefs.view = View::ByShot,
            KeyCode::Char('2') if plotting => self.prefs.view = View::Tune,
            KeyCode::Char('3') if plotting => self.prefs.view = View::Orbit,
            KeyCode::Char('x') => self.prefs.planes = PlaneChoice::H,
            KeyCode::Char('y') => self.prefs.planes = PlaneChoice::V,
            KeyCode::Char('b') => self.prefs.planes = PlaneChoice::Both,
            KeyCode::Char('s') if plotting => self.range(TurnRange::STANDARD),
            KeyCode::Char('k') if plotting => self.range(TurnRange::FIRST_1000),
            KeyCode::Char('r') if plotting => self.start_edit(InputField::Range),
            KeyCode::Char('n') if self.prefs.screen == Screen::Live => {
                self.start_edit(InputField::Depth)
            }
            KeyCode::Char('p') if self.prefs.screen == Screen::Live => self.pause(),
            KeyCode::Left if plotting => self.step_shot(-1),
            KeyCode::Right if plotting => self.step_shot(1),
            KeyCode::Up if self.prefs.screen == Screen::Saved => self.step_shot(-1),
            KeyCode::Down if self.prefs.screen == Screen::Saved => self.step_shot(1),
            KeyCode::PageUp if self.prefs.screen == Screen::Saved => self.saved_pager(false),
            KeyCode::PageDown if self.prefs.screen == Screen::Saved => self.saved_pager(true),
            KeyCode::Up if self.prefs.screen == Screen::Spec => {
                self.spec_scroll = self.spec_scroll.saturating_sub(1)
            }
            KeyCode::Down if self.prefs.screen == Screen::Spec => {
                self.spec_scroll = self.spec_scroll.saturating_add(1)
            }
            KeyCode::PageUp if self.prefs.screen == Screen::Spec => {
                self.spec_scroll = self.spec_scroll.saturating_sub(12)
            }
            KeyCode::PageDown if self.prefs.screen == Screen::Spec => {
                self.spec_scroll = self.spec_scroll.saturating_add(12)
            }
            KeyCode::Home if self.prefs.screen == Screen::Spec => self.spec_scroll = 0,
            KeyCode::Char('[') | KeyCode::Char(',') => {
                self.orbit_slot = self.orbit_slot.saturating_sub(1)
            }
            KeyCode::Char(']') | KeyCode::Char('.') => {
                self.orbit_slot = (self.orbit_slot + 1).min(SLOTS - 1)
            }
            KeyCode::Char('d') if self.prefs.screen == Screen::Live => {
                self.endpoint_values = !self.endpoint_values
            }
            KeyCode::Char('f') if self.prefs.screen == Screen::Live => {
                self.full_spill = !self.full_spill
            }
            KeyCode::Char('f' | 'F') if self.prefs.screen == Screen::Saved => {
                if let Err(error) = self.request_refit(key.code == KeyCode::Char('F')) {
                    self.error = Some(error.to_string());
                }
            }
            KeyCode::Char('S') => match self.prefs.save(self.prefs_file.as_deref()) {
                Ok(()) => self.notice = Some("Personal display defaults saved".to_owned()),
                Err(error) => self.error = Some(format!("{error:#}")),
            },
            _ => {}
        }
        true
    }
}
