//! Route the dedicated measurement's input separately from the TBT waterfall.

use super::ops::{self, OpsAction};
use super::state::View;
use super::tune::{recent::Control, transport::Planes, TuneAction, TuneState};
use super::{inside, Action, DringDashboard, Ui};
use crate::views::DashEvent;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use pv_registry::Handle;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    Ring,
    Measurement,
    Details,
    Settings,
    Field,
    Confirmation,
    Browser,
    Recent,
    RecentField,
    PrivateField,
    DateField,
}

impl Layer {
    pub(super) fn modal(self) -> bool {
        !matches!(self, Self::Ring | Self::Measurement)
    }
}

fn tune_hit(ui: &Ui, mouse: &MouseEvent) -> Option<TuneAction> {
    ui.hits.iter().rev().find_map(|(r, a)| match a {
        Action::Tune(action) if inside(*r, mouse.column, mouse.row) => Some(action.clone()),
        _ => None,
    })
}

impl TuneState {
    pub(super) fn recent_key(&mut self, key: &KeyEvent) {
        match (self.recent.edit.is_none(), key.code) {
            (true, KeyCode::Char('x')) => self.set_planes(Planes::X),
            (true, KeyCode::Char('y')) => self.set_planes(Planes::Y),
            (true, KeyCode::Char('b')) => self.set_planes(Planes::Both),
            _ => self.recent.key(key),
        }
    }

    pub(super) fn recent_mouse_action(&self, mouse: &MouseEvent, ui: &Ui) -> Option<TuneAction> {
        if self.recent.edit.is_some() {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => tune_hit(ui, mouse),
            MouseEventKind::ScrollUp => Some(TuneAction::RecentControl(Control::Step(-3))),
            MouseEventKind::ScrollDown => Some(TuneAction::RecentControl(Control::Step(3))),
            _ => None,
        }
    }
}

impl DringDashboard {
    pub(crate) fn accepts_display_shortcut(&self) -> bool {
        !self.wants_text()
            || matches!(
                self.tune_layer(),
                Layer::Recent | Layer::Browser | Layer::Settings
            )
    }

    pub(super) fn tune_layer(&self) -> Layer {
        let t = &self.state.tune;
        if self.state.view != View::Tune {
            Layer::Ring
        } else if t.recent.open && t.recent.edit.is_some() {
            Layer::RecentField
        } else if t.recent.open {
            Layer::Recent
        } else if t.confirming {
            Layer::Confirmation
        } else if t.browser.open && t.browser.before_edit.is_some() {
            Layer::DateField
        } else if t.browser.open && t.browser.draft.editing.is_some() {
            Layer::PrivateField
        } else if t.browser.open {
            Layer::Browser
        } else if t.editor.editing.is_some() {
            Layer::Field
        } else if t.editor.open {
            Layer::Settings
        } else if t.details_open {
            Layer::Details
        } else {
            Layer::Measurement
        }
    }

    pub(super) fn tune_key(&mut self, k: &KeyEvent, registry: &Handle) -> DashEvent {
        let s = &mut self.state;
        if s.tune.recent.open {
            s.tune.recent_key(k);
            return DashEvent::Consumed;
        }
        if s.tune.browser_key(k) || s.tune.key(k) {
            return DashEvent::Consumed;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Backspace => s.show_view(View::Overview, registry),
            KeyCode::Char('t') => s.show_view(View::Tbt, registry),
            KeyCode::Char('D') => s.toggle_donut(registry),
            KeyCode::Char('p') => {
                if s.tune.browser.following {
                    s.tune.pause_capture();
                } else {
                    s.tune.capture_live();
                }
            }
            KeyCode::Char('E') => ops::apply(s, OpsAction::Export, registry),
            _ => return DashEvent::NotConsumed,
        }
        DashEvent::Consumed
    }

    pub(super) fn tune_modal_mouse(&mut self, m: &MouseEvent, registry: &Handle) -> DashEvent {
        let layer = self.tune_layer();
        if matches!(layer, Layer::Recent | Layer::RecentField) {
            if let Some(action) = self.state.tune.recent_mouse_action(m, &self.ui) {
                self.apply(Action::Tune(action), registry);
            }
            return DashEvent::Consumed;
        }
        if matches!(layer, Layer::Field | Layer::PrivateField | Layer::DateField) {
            // Enter stages the typed value. Esc restores the previous value.
            return DashEvent::Consumed;
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(action) = tune_hit(&self.ui, m) {
                    self.apply(Action::Tune(action), registry);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let delta = if m.kind == MouseEventKind::ScrollUp {
                    -3
                } else {
                    3
                };
                let t = &mut self.state.tune;
                match layer {
                    Layer::Confirmation => {
                        t.confirm_scroll = t.confirm_scroll.saturating_add_signed(delta)
                    }
                    Layer::Details => {
                        t.details_scroll = t.details_scroll.saturating_add_signed(delta)
                    }
                    Layer::Settings => t.editor.move_by(delta),
                    Layer::Browser => {
                        if t.browser.pane == super::tune::browser::Pane::Private {
                            t.browser.draft.move_by(delta);
                        } else {
                            t.browser.cursor = t
                                .browser
                                .cursor
                                .saturating_add_signed(delta)
                                .min(t.browser.rows().len().saturating_sub(1));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        DashEvent::Consumed
    }
}
