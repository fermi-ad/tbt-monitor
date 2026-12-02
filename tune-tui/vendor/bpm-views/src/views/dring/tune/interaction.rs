//! Local TUNE navigation and settings interaction.
use super::*;

#[derive(Clone, Debug, PartialEq)]
pub enum TuneAction {
    Plane(Planes),
    Window(isize),
    Settings,
    Close,
    Field(usize),
    EditPath(&'static str),
    Apply,
    Confirm,
    Cancel,
    Reload,
    Defaults,
    Details,
    CapturePause,
    CapturePrevious,
    CaptureNext,
    CaptureLive,
    History,
    Recent,
    RecentControl(recent::Control),
    Replay,
    BrowserTab(browser::Pane),
    BrowserRow(usize),
    BrowserLoad,
    BrowserMore,
    BrowserBefore,
    BrowserReplay,
    BrowserClose,
    PrivateField(usize),
    PrivateRun,
    Original,
    ReplayCandidate,
}
impl TuneState {
    pub fn action(&mut self, action: TuneAction, registry: &Handle, feed: &Feed, now: f64) {
        if self.pending.is_some()
            && matches!(
                action,
                TuneAction::Field(_)
                    | TuneAction::EditPath(_)
                    | TuneAction::Apply
                    | TuneAction::Reload
                    | TuneAction::Defaults
            )
        {
            self.message =
                Some("Wait for the pending receipt/readback before editing again".into());
            return;
        }
        match action {
            TuneAction::CapturePause => {
                if self.browser.following {
                    self.pause_capture();
                } else {
                    self.capture_live();
                }
            }
            TuneAction::CapturePrevious => self.capture_step(-1),
            TuneAction::CaptureNext => self.capture_step(1),
            TuneAction::CaptureLive => self.capture_live(),
            TuneAction::Recent => self.recent.enter(),
            TuneAction::RecentControl(control) => self.recent.control(control),
            TuneAction::History => self.browser.open(browser::Pane::Recent),
            TuneAction::Replay => self.browser.open(browser::Pane::Archive),
            TuneAction::BrowserTab(p) => self.browser.open(p),
            TuneAction::BrowserRow(i) => self.browser.cursor = i,
            TuneAction::BrowserLoad => self.browser_activate(false),
            TuneAction::BrowserMore => self.browser.queue_more(),
            TuneAction::BrowserBefore => self.browser.edit_before(),
            TuneAction::BrowserReplay => self.browser_activate(true),
            TuneAction::BrowserClose => {
                self.browser.open = false;
                self.browser.draft.editing = None;
                self.browser.before_edit = None;
            }
            TuneAction::PrivateField(i) => {
                self.browser.draft.cursor = i;
                self.browser.draft.start_edit();
            }
            TuneAction::PrivateRun => self.request_replay(),
            TuneAction::Original => self.restore_original(),
            TuneAction::ReplayCandidate => {
                if let Some(id) = self.browser.archive_id.clone() {
                    self.open_replay_draft(
                        "archive",
                        rpc::Entry {
                            id,
                            ..Default::default()
                        },
                    );
                }
            }
            TuneAction::Plane(p) => self.set_planes(p),
            TuneAction::Window(delta) => self.step_window(delta),
            TuneAction::Settings => self.open_settings(),
            TuneAction::Close => {
                self.recent.control(recent::Control::Close);
                self.confirming = false;
                self.editor.open = false;
                self.editor.editing = None;
                self.editor.requested_path = None;
                self.details_open = false;
            }
            TuneAction::Field(i) => {
                self.editor.cursor = i;
                if !epics_client::read_only::on() {
                    self.editor.start_edit();
                }
            }
            TuneAction::EditPath(path) => {
                self.open_settings();
                self.editor.requested_path = Some(path);
                if self.accepted.is_some() {
                    self.editor.focus_requested(!epics_client::read_only::on());
                }
            }
            TuneAction::Apply => self.prepare_apply(feed),
            TuneAction::Confirm => self.send(registry, feed, now),
            TuneAction::Cancel => self.confirming = false,
            TuneAction::Reload => {
                if self.accepted.is_some() {
                    self.reload();
                    self.message = Some("Loaded accepted settings; local edits discarded".into());
                }
            }
            TuneAction::Defaults => self.reset_defaults(),
            TuneAction::Details => {
                self.details_open = !self.details_open;
                self.details_scroll = 0;
            }
        }
    }
    pub fn key(&mut self, key: &crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;
        if self.confirming {
            match key.code {
                KeyCode::Esc => self.confirming = false,
                KeyCode::Up => self.confirm_scroll = self.confirm_scroll.saturating_sub(1),
                KeyCode::Down => self.confirm_scroll += 1,
                KeyCode::PageUp => self.confirm_scroll = self.confirm_scroll.saturating_sub(10),
                KeyCode::PageDown => self.confirm_scroll += 10,
                _ => {}
            }
            return true;
        }
        if self.editor.editing.is_some() {
            match key.code {
                KeyCode::Esc => self.editor.editing = None,
                KeyCode::Enter => {
                    self.editor.accept_edit();
                }
                _ => self.editor.editing.as_mut().unwrap().key(key),
            }
            return true;
        }
        if self.details_open {
            match key.code {
                KeyCode::Esc | KeyCode::Char('d') => self.details_open = false,
                KeyCode::Down => self.details_scroll += 1,
                KeyCode::Up => self.details_scroll = self.details_scroll.saturating_sub(1),
                KeyCode::PageDown => self.details_scroll += 10,
                KeyCode::PageUp => self.details_scroll = self.details_scroll.saturating_sub(10),
                _ => {}
            }
            return true;
        }
        if self.editor.open {
            match key.code {
                KeyCode::Esc => {
                    self.editor.open = false;
                    self.editor.requested_path = None;
                }
                KeyCode::Up => self.editor.move_by(-1),
                KeyCode::Down | KeyCode::Tab => self.editor.move_by(1),
                KeyCode::BackTab => self.editor.move_by(-1),
                KeyCode::PageUp => self.editor.move_by(-10),
                KeyCode::PageDown => self.editor.move_by(10),
                KeyCode::Home => self.editor.cursor = 0,
                KeyCode::End => self.editor.cursor = self.editor.rows().len().saturating_sub(1),
                KeyCode::Enter if self.pending.is_none() && !epics_client::read_only::on() => {
                    self.editor.start_edit()
                }
                _ => {}
            }
            return true;
        }
        match key.code {
            KeyCode::Char('j') => self.recent.enter(),
            KeyCode::Char('s') | KeyCode::Char('e') => self.open_settings(),
            KeyCode::Char('x') => self.set_planes(Planes::X),
            KeyCode::Char('y') => self.set_planes(Planes::Y),
            KeyCode::Char('b') => self.set_planes(Planes::Both),
            KeyCode::Left => self.step_window(-1),
            KeyCode::Right => self.step_window(1),
            KeyCode::Char('d') => {
                self.details_open = true;
                self.details_scroll = 0;
            }
            KeyCode::Char('0') | KeyCode::Char('z') => {
                self.trajectory_plot.reset();
                self.spectrum_plot.reset();
            }
            _ => return false,
        }
        true
    }
}
