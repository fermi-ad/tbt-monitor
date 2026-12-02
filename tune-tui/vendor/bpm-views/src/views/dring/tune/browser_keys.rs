//! Capture keys own only TUNE; modal text never leaks into spill navigation.
use super::{browser::Pane, TuneState};
use crossterm::event::{KeyCode, KeyEvent};
impl TuneState {
    pub fn browser_key(&mut self, k: &KeyEvent) -> bool {
        if self.browser.open {
            if self.browser.before_edit.is_some() {
                match k.code {
                    KeyCode::Esc => self.browser.before_edit = None,
                    KeyCode::Enter => {
                        self.accept_before_date();
                    }
                    _ => self.browser.before_edit.as_mut().unwrap().key(k),
                }
                return true;
            }
            if self.browser.pane == Pane::Private {
                if self.browser.draft.editing.is_some() {
                    match k.code {
                        KeyCode::Esc => self.browser.draft.editing = None,
                        KeyCode::Enter => {
                            self.browser.draft.accept_edit();
                        }
                        _ => self.browser.draft.editing.as_mut().unwrap().key(k),
                    }
                } else {
                    match k.code {
                        KeyCode::Esc => self.browser.open = false,
                        KeyCode::Up => self.browser.draft.move_by(-1),
                        KeyCode::Down | KeyCode::Tab => self.browser.draft.move_by(1),
                        KeyCode::PageUp => self.browser.draft.move_by(-10),
                        KeyCode::PageDown => self.browser.draft.move_by(10),
                        KeyCode::Home => self.browser.draft.cursor = 0,
                        KeyCode::End => {
                            self.browser.draft.cursor =
                                self.browser.draft.rows().len().saturating_sub(1)
                        }
                        KeyCode::Enter => self.browser.draft.start_edit(),
                        KeyCode::Char('r') => self.request_replay(),
                        _ => {}
                    }
                }
            } else {
                let n = self.browser.rows().len();
                match k.code {
                    KeyCode::Esc => self.browser.open = false,
                    KeyCode::Up => self.browser.cursor = self.browser.cursor.saturating_sub(1),
                    KeyCode::Down => {
                        self.browser.cursor = (self.browser.cursor + 1).min(n.saturating_sub(1))
                    }
                    KeyCode::PageUp => self.browser.cursor = self.browser.cursor.saturating_sub(10),
                    KeyCode::PageDown => {
                        self.browser.cursor = (self.browser.cursor + 10).min(n.saturating_sub(1))
                    }
                    KeyCode::Home => self.browser.cursor = 0,
                    KeyCode::End => self.browser.cursor = n.saturating_sub(1),
                    KeyCode::Enter => self.browser_activate(false),
                    KeyCode::Char('r') => self.browser_activate(true),
                    KeyCode::Char('m') => self.browser.queue_more(),
                    KeyCode::Char('g') => self.browser.edit_before(),
                    KeyCode::Tab => {
                        let p = if self.browser.pane == Pane::Recent {
                            Pane::Saved
                        } else {
                            Pane::Recent
                        };
                        self.browser.open(p);
                    }
                    _ => {}
                }
            }
            return true;
        }
        if self.confirming || self.editor.open || self.details_open || self.editor.editing.is_some()
        {
            return false;
        }
        match k.code {
            KeyCode::PageUp => self.capture_step(-1),
            KeyCode::PageDown => self.capture_step(1),
            KeyCode::End => self.capture_live(),
            KeyCode::Char('h') => self.browser.open(Pane::Recent),
            KeyCode::Char('r') => self.browser.open(Pane::Archive),
            _ => return false,
        }
        true
    }

    fn accept_before_date(&mut self) {
        let text = self
            .browser
            .before_edit
            .as_ref()
            .unwrap()
            .text
            .trim()
            .trim_end_matches('Z');
        let parsed = if text.is_empty() {
            Some(None)
        } else {
            let time = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M"))
                .ok()
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                });
            time.and_then(|d| u64::try_from(d.and_utc().timestamp_millis()).ok())
                .map(Some)
        };
        let Some(before) = parsed else {
            self.browser.message = Some(
                "Use UTC YYYY-MM-DD or YYYY-MM-DD HH:MM[:SS]; blank removes the date limit".into(),
            );
            return;
        };
        self.browser.before_ms = before;
        self.browser.before_edit = None;
        if self.browser.pane == Pane::Recent {
            self.browser.pane = Pane::Saved;
        }
        if self.browser.pane == Pane::Saved {
            self.browser.saved.clear();
            self.browser.saved_next = None;
            self.browser.saved_loaded = false;
        } else {
            self.browser.archives.clear();
            self.browser.archive_next = None;
        }
        self.browser.cursor = 0;
        self.browser.queued = Some(super::browser::Request::List {
            kind: self.browser.pane,
            more: false,
            bootstrap: false,
        });
        self.browser.message =
            Some("Loading captures before the UTC date; selection stays pinned".into());
    }
}
