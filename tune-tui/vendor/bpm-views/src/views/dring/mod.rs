//! Delivery Ring (`DR:BPM:*`, 30 nodes, 120 BPMs), the Flutter page's port over
//! direct PVA: node grid, BPM table, four orbit types, TBT of up to 8 BPMs with a
//! spectrum, the server's tune measurement and settings, arrays and test mode.
//!
//! Every click target is recorded while drawing. Writes only leave through the
//! dialog's button: see `controls.rs` and `tune/transactions.rs`.

pub mod controls;
mod dialog;
pub mod donut;
mod donut_ui;
pub use self::donut_ui::HELP as DONUT_HELP;
mod arm;
pub mod feed;
mod head;
mod head_orbit;
mod ops;
mod overview;
mod panels;
pub mod state;
mod tbt;
mod tbt_fft;
mod tbt_layout;
mod tbt_picker;
pub mod tune;
mod tune_nav;
mod ui;
pub mod writes;

use self::controls::{ArrayField, Input, InputTarget, PlotId};
use self::feed::Level;
use self::state::{now_secs, DringState, FftSource, Panel, View};
use self::ui::{fg, put, Hits};
use crate::theme;
use crate::views::DashEvent;
use crate::widgets::axis::AxisSide;
use crate::widgets::dense_plot::PlotEvent;
use bpm_registry::dring::orbit::OrbitType;
use bpm_registry::dring::setting_pv;
use bpm_registry::dring::spectrum::Gaps;
use bpm_registry::dring::test_mode::{test_mode_banner, TestModeState, TestRequest};
use bpm_registry::Plane;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
};
use pv_registry::Handle;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;
use std::time::{Duration, Instant};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const PANEL_MAX: u16 = 72;

/// What a click on something drawn does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    View(View),
    Tune(tune::TuneAction),
    Panel(Panel),
    Ghosts,
    Depth,
    Delta,
    Capture,
    FftSource,
    FftGaps,
    OrbitType(OrbitType),
    OrbitEvent(&'static str),
    Node(usize),
    Row(usize),
    Pick(usize),
    ClearTbt,
    Plane(Option<Plane>),
    House(u32),
    Search,
    Defs(bool),
    EditSetting(&'static str),
    EditGate,
    GateScope(bool),
    Commit,
    Discard,
    Field(ArrayField),
    EditElement(usize),
    Apply,
    Revert,
    EditMinutes,
    Test(TestRequest),
    Trigger,
    LogLevel(Level),
    LogClear,
    DialogConfirm,
    DialogCancel,
    Ops(ops::OpsAction),
}

/// What this frame drew: its click targets and the areas the wheel acts on.
#[derive(Default)]
pub struct Ui {
    pub hits: Hits,
    pub table: Rect,
    pub panel: Rect,
    pub panel_scroll: usize,
    pub dialog_scroll: usize,
}

pub struct DringDashboard {
    pub state: DringState,
    ui: Ui,
    last_row: Option<(Instant, usize)>,
    hover: Option<PlotId>,
}

fn inside(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
}

impl DringDashboard {
    pub fn new(registry: &Handle) -> Self {
        let mut state = DringState::new();
        state.replan(registry);
        Self {
            state,
            ui: Ui::default(),
            last_row: None,
            hover: None,
        }
    }

    /// A field, picker or TUNE subpage owns the keyboard, including `?`.
    pub fn wants_text(&self) -> bool {
        self.state.controls.input.is_some()
            || self.state.ops.axis.is_some()
            || self.state.ops.picker.is_some()
            || (self.state.arm.entry.is_some() && self.state.view == View::Tbt)
            || self.tune_layer().modal()
    }

    pub fn tick(&mut self, registry: &Handle) -> bool {
        self.state.tick_at(registry, now_secs())
    }

    // ---- input -----------------------------------------------------------

    fn open_input(&mut self, target: InputTarget, text: String) {
        self.state.controls.input = Some(Input { target, text });
    }

    fn accept_input(&mut self, registry: &Handle) {
        let Some(input) = self.state.controls.input.take() else {
            return;
        };
        let s = &mut self.state;
        let _ = registry;
        match input.target {
            InputTarget::Search => {
                s.filter.query = input.text;
                self.refilter();
            }
            InputTarget::Minutes => s.controls.minutes_text = Some(input.text),
            InputTarget::Setting(n) => controls::stage_setting(s, n, &input.text),
            InputTarget::Gate => controls::stage_gate(s, &input.text),
            InputTarget::Element(i) => {
                if let Some(why) = controls::array_block(s) {
                    s.controls.array_message = Some(why);
                } else {
                    s.controls.array_message = s.controls.edit.stage(i, &input.text);
                }
            }
        }
    }

    fn plot_mut(&mut self, p: PlotId) -> &mut crate::widgets::dense_plot::DensePlotState {
        ops::plot_mut(&mut self.state, p)
    }

    fn open_pin(&mut self, p: PlotId) {
        ops::open_axis(&mut self.state, p, AxisSide::Left);
    }

    fn refilter(&mut self) {
        let s = &mut self.state;
        if !s.rows().is_empty() {
            s.snap_cursor();
        }
    }

    fn reset_plots(&mut self) {
        for p in [PlotId::H, PlotId::V, PlotId::Pos, PlotId::Int, PlotId::Fft] {
            self.plot_mut(p).reset();
        }
    }

    fn apply(&mut self, a: Action, registry: &Handle) {
        let s = &mut self.state;
        match a {
            Action::View(v) => s.show_view(v, registry),
            Action::Tune(a) => {
                if s.view == View::Tune {
                    s.tune.action(a, registry, &s.feed, s.now);
                }
            }
            Action::Panel(p) => {
                s.panel = if s.panel == Some(p) { None } else { Some(p) };
                self.ui.panel_scroll = 0;
            }
            Action::Ghosts => s.ghosts_on = !s.ghosts_on,
            Action::Depth => s.cycle_depth(),
            Action::Delta => s.toggle_delta(),
            Action::Capture => s.capture_ref(),
            Action::FftSource => {
                s.fft.source = match s.fft.source {
                    FftSource::Position => FftSource::Intensity,
                    FftSource::Intensity => FftSource::Position,
                };
                s.fft_plot.refit();
            }
            Action::FftGaps => {
                s.fft.gaps = match s.fft.gaps {
                    Gaps::LongestRun => Gaps::FillMean,
                    Gaps::FillMean => Gaps::LongestRun,
                };
            }
            Action::OrbitType(t) => s.set_type(t, registry),
            Action::OrbitEvent(e) => s.set_event(e, registry),
            Action::Node(n) => s.select_node(n),
            Action::Row(i) => {
                let now = Instant::now();
                let twice = matches!(self.last_row, Some((t, r)) if r == i && now.duration_since(t) < DOUBLE_CLICK);
                if twice {
                    self.last_row = None;
                    s.open_tbt(i, registry);
                } else {
                    self.last_row = Some((now, i));
                    s.set_cursor(i);
                }
            }
            Action::Pick(i) => {
                s.set_cursor(i);
                s.toggle_tbt(i, registry);
            }
            Action::ClearTbt => s.clear_tbt(registry),
            Action::Plane(p) => {
                s.filter.plane = p;
                self.refilter();
            }
            Action::House(h) => {
                match s.filter.houses.iter().position(|x| *x == h) {
                    Some(k) => {
                        s.filter.houses.remove(k);
                    }
                    None => s.filter.houses.push(h),
                }
                self.refilter();
            }
            Action::Search => {
                let q = s.filter.query.clone();
                self.open_input(InputTarget::Search, q);
            }
            Action::Defs(on) => s.defs_tab = on,
            Action::EditSetting(n) => {
                let block = controls::write_block(s, None)
                    .or_else(|| controls::readback_problem(s, &setting_pv(n)));
                if let Some(why) = block {
                    s.controls.message = Some(format!("{n}: {why}"));
                } else {
                    let text = s
                        .feed
                        .scalar(&setting_pv(n))
                        .map_or(String::new(), |v| format!("{}", v as i64));
                    self.open_input(InputTarget::Setting(n), text);
                }
            }
            Action::EditGate => {
                let pv = bpm_registry::dring::node_pv(
                    bpm_registry::dring::NODES[s.node],
                    "GATE_MARKER_DELAY",
                );
                let block = controls::write_block(s, Some(s.node))
                    .or_else(|| controls::readback_problem(s, &pv));
                if let Some(why) = block {
                    s.controls.message = Some(format!("GATE_MARKER_DELAY: {why}"));
                } else {
                    let text = s.feed.int(&pv).map_or(String::new(), |v| v.to_string());
                    self.open_input(InputTarget::Gate, text);
                }
            }
            Action::GateScope(all) => s.controls.gate_all = all,
            Action::Commit => controls::commit(s),
            Action::Discard => {
                s.controls.staged = None;
                s.controls.message = None;
            }
            Action::Field(f) => s.controls.select_field(f),
            Action::EditElement(i) => {
                let cur = s.controls.edit.staged.get(&i).copied();
                let rb = controls::array_readback(s).and_then(|a| a.get(i).copied());
                let text = cur.or(rb).map_or(String::new(), |v| format!("{v}"));
                self.open_input(InputTarget::Element(i), text);
            }
            Action::Apply => controls::apply_array(s),
            Action::Revert => {
                s.controls.edit.clear();
                s.controls.array_message = None;
            }
            Action::EditMinutes => {
                let m = controls::minutes_wanted(s).to_string();
                self.open_input(InputTarget::Minutes, m);
            }
            Action::Test(r) => controls::request_test(s, r),
            Action::Trigger => controls::request_trigger(s),
            Action::LogLevel(l) => s.controls.log_level = l,
            Action::LogClear => s.feed.clear_log(),
            Action::DialogConfirm => {
                self.ui.dialog_scroll = 0;
                controls::confirm_dialog(s, registry);
            }
            Action::DialogCancel => {
                self.ui.dialog_scroll = 0;
                s.controls.dialog = None;
            }
            Action::Ops(a) => ops::apply(s, a, registry),
        }
    }

    fn key_input(&mut self, k: &KeyEvent, registry: &Handle) {
        let live_search = matches!(
            self.state.controls.input.as_ref().map(|i| &i.target),
            Some(InputTarget::Search)
        );
        match k.code {
            KeyCode::Esc => {
                self.state.controls.input = None;
                if live_search {
                    self.state.filter.query.clear();
                }
            }
            KeyCode::Enter => self.accept_input(registry),
            KeyCode::Backspace => {
                if let Some(i) = &mut self.state.controls.input {
                    i.text.pop();
                }
            }
            KeyCode::Char(c) => {
                if let Some(i) = &mut self.state.controls.input {
                    i.text.push(c);
                }
            }
            _ => {}
        }
        if live_search {
            if let Some(i) = &self.state.controls.input {
                self.state.filter.query = i.text.clone();
                self.refilter();
            }
        }
    }

    fn key(&mut self, k: &KeyEvent, registry: &Handle) -> DashEvent {
        if let Some(e) = ops::modal_key(self, k, registry) {
            return e;
        }
        if self.state.controls.input.is_some() {
            self.key_input(k, registry);
            return DashEvent::Consumed;
        }
        if ops::arm_row::entry_key(&mut self.state, k.code) {
            return DashEvent::Consumed;
        }
        // Enter and Space never send: a write takes a click.
        if self.state.controls.dialog.is_some() {
            if k.code == KeyCode::Esc {
                self.apply(Action::DialogCancel, registry);
            }
            return DashEvent::Consumed;
        }
        if self.state.view == View::Tune {
            return self.tune_key(k, registry);
        }
        if let Some(e) = donut_ui::key(&mut self.state, k) {
            return e;
        }
        let tbt = self.state.view == View::Tbt;
        let s = &mut self.state;
        match k.code {
            KeyCode::Left => s.step_node(-1),
            KeyCode::Right => s.step_node(1),
            KeyCode::Up => s.move_cursor(-1),
            KeyCode::Down => s.move_cursor(1),
            KeyCode::Enter if !tbt => {
                let c = s.cursor;
                s.open_tbt(c, registry);
            }
            KeyCode::Enter | KeyCode::Char(' ') if tbt => {
                let c = s.cursor;
                s.toggle_tbt(c, registry);
            }
            KeyCode::Esc | KeyCode::Backspace => {
                if !s.close_top(registry) {
                    return DashEvent::NotConsumed;
                }
            }
            KeyCode::Char('t') => {
                let v = if tbt { View::Overview } else { View::Tbt };
                s.show_view(v, registry);
            }
            KeyCode::Char('D') => s.toggle_donut(registry),
            KeyCode::Char('u') => s.show_view(View::Tune, registry),
            KeyCode::Char('s') => self.apply(Action::Panel(Panel::Settings), registry),
            KeyCode::Char('T') => self.apply(Action::Panel(Panel::Test), registry),
            KeyCode::Char('l') => self.apply(Action::Panel(Panel::Log), registry),
            KeyCode::Char('g') => s.ghosts_on = !s.ghosts_on,
            KeyCode::Char('G') => s.cycle_depth(),
            KeyCode::Char('R') => s.capture_ref(),
            KeyCode::Char('d') => s.toggle_delta(),
            KeyCode::Char('c') => s.clear_tbt(registry),
            KeyCode::Char('/') => self.apply(Action::Search, registry),
            KeyCode::Char('f') => {
                if !tbt {
                    s.show_view(View::Tbt, registry);
                }
                ops::panes::toggle(s, ops::panes::Pane::Fft, registry);
            }
            KeyCode::Char('i') => self.apply(Action::FftSource, registry),
            KeyCode::Char('m') => self.apply(Action::FftGaps, registry),
            KeyCode::Char('0') | KeyCode::Char('z') => self.reset_plots(),
            KeyCode::Char('e') => {
                // The plot under the mouse, else the first one on screen.
                let shown = self.active_plots();
                let p = self
                    .hover
                    .filter(|h| shown.contains(h))
                    .or(shown.first().copied())
                    .unwrap_or(if tbt { PlotId::Pos } else { PlotId::H });
                self.open_pin(p);
            }
            _ => return ops::key(s, k, registry),
        }
        DashEvent::Consumed
    }

    /// The plots drawn in the last frame (a pane too short to draw, such as
    /// an FFT under 4 rows, is not one), in screen order.
    fn active_plots(&self) -> Vec<PlotId> {
        let s = &self.state;
        let ids: &[PlotId] = match s.view {
            View::Overview => &[PlotId::H, PlotId::V],
            View::Tbt => &[PlotId::Pos, PlotId::Int, PlotId::Fft],
            View::Tune => &[PlotId::TuneTrajectory, PlotId::TuneSpectrum],
            View::Donut => &[],
        };
        ids.iter()
            .copied()
            .filter(|p| match p {
                PlotId::H => s.h_plot.drawn(),
                PlotId::V => s.v_plot.drawn(),
                PlotId::Pos => s.pos_plot.drawn(),
                PlotId::Int => s.int_plot.drawn(),
                PlotId::Fft => s.fft_plot.drawn(),
                PlotId::TuneTrajectory => s.tune.trajectory_plot.drawn(),
                PlotId::TuneSpectrum => s.tune.spectrum_plot.drawn(),
            })
            .collect()
    }

    fn mouse(&mut self, m: &MouseEvent, registry: &Handle) -> DashEvent {
        if let Some(e) = ops::modal_mouse(self, m, registry) {
            return e;
        }
        if self.tune_layer().modal() {
            return self.tune_modal_mouse(m, registry);
        }
        let (col, row) = (m.column, m.row);
        let modal = self.state.controls.dialog.is_some();
        if modal {
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    let hit = self
                        .ui
                        .hits
                        .iter()
                        .rev()
                        .find(|(r, _)| inside(*r, col, row));
                    if let Some(a) = hit.map(|h| h.1.clone()) {
                        self.apply(a, registry);
                    }
                }
                MouseEventKind::ScrollDown => self.ui.dialog_scroll += 1,
                MouseEventKind::ScrollUp => {
                    self.ui.dialog_scroll = self.ui.dialog_scroll.saturating_sub(1)
                }
                _ => {}
            }
            return DashEvent::Consumed;
        }
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            // A click elsewhere (the 3D view too) abandons an edit in progress.
            if self.state.controls.input.is_some() {
                self.state.controls.input = None;
            }
        }
        if let Some(e) = donut_ui::mouse(&mut self.state, m) {
            return e;
        }
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let hit = self
                .ui
                .hits
                .iter()
                .rev()
                .find(|(r, _)| inside(*r, col, row));
            if let Some(a) = hit.map(|h| h.1.clone()) {
                self.apply(a, registry);
                return DashEvent::Consumed;
            }
        }
        let wheel = match m.kind {
            MouseEventKind::ScrollDown => Some(3_i32),
            MouseEventKind::ScrollUp => Some(-3),
            _ => None,
        };
        if let Some(d) = wheel {
            if self.state.panel.is_some() && inside(self.ui.panel, col, row) {
                self.ui.panel_scroll = self.ui.panel_scroll.saturating_add_signed(d as isize);
                return DashEvent::Consumed;
            }
            if inside(self.ui.table, col, row) {
                let s = &mut self.state;
                s.table_follow = false;
                s.table_scroll = s.table_scroll.saturating_add_signed(d as isize);
                return DashEvent::Consumed;
            }
        }
        let pan_y = true;
        for p in self.active_plots() {
            let plot = self.plot_mut(p);
            if plot.contains(col, row) {
                self.hover = Some(p);
            }
            let plot = self.plot_mut(p);
            match plot.on_mouse(m, pan_y) {
                PlotEvent::None => continue,
                PlotEvent::Changed => {}
                PlotEvent::Title => self.open_pin(p),
                PlotEvent::Axis(side) => ops::open_axis(&mut self.state, p, side),
                PlotEvent::Clicked(x) => {
                    let vertical = p == PlotId::V;
                    if p == PlotId::TuneTrajectory {
                        self.state.tune.select_center(x);
                    } else if matches!(p, PlotId::H | PlotId::V) {
                        if let Some(i) = overview::bpm_at_x(vertical, x) {
                            self.state.set_cursor(i);
                        }
                    }
                }
            }
            self.share_turns(p);
        }
        DashEvent::Consumed
    }

    /// Position and intensity share one turn axis.
    fn share_turns(&mut self, from: PlotId) {
        let s = &mut self.state;
        match from {
            PlotId::Pos => s.int_plot.vp.set_x(s.pos_plot.vp.x_override()),
            PlotId::Int => s.pos_plot.vp.set_x(s.int_plot.vp.x_override()),
            _ => {}
        }
    }

    pub fn handle_event(&mut self, ev: &Event, registry: &Handle) -> DashEvent {
        let layer = self.tune_layer();
        let result = match ev {
            Event::Key(k) if k.kind == KeyEventKind::Press => self.key(k, registry),
            Event::Mouse(m) => self.mouse(m, registry),
            Event::Paste(text) if layer == tune_nav::Layer::RecentField => {
                if let Some(edit) = &mut self.state.tune.recent.edit {
                    edit.insert(text.trim());
                }
                DashEvent::Consumed
            }
            Event::Paste(text) if layer == tune_nav::Layer::DateField => {
                if let Some(field) = &mut self.state.tune.browser.before_edit {
                    field.insert(text);
                }
                DashEvent::Consumed
            }
            Event::Paste(text) if layer == tune_nav::Layer::PrivateField => {
                if let Some(field) = &mut self.state.tune.browser.draft.editing {
                    field.insert(text);
                }
                DashEvent::Consumed
            }
            Event::Paste(text) if layer == tune_nav::Layer::Field => {
                if let Some(field) = &mut self.state.tune.editor.editing {
                    field.insert(text);
                }
                DashEvent::Consumed
            }
            Event::Paste(t) => ops::paste(self, t),
            _ => DashEvent::NotConsumed,
        };
        if self.tune_layer() != layer {
            // Events can arrive between draws. Only targets from the newly
            // drawn layer can open or confirm an editor operation.
            self.ui.hits.clear();
            self.state.replan(registry);
        }
        result
    }

    // ---- drawing ---------------------------------------------------------

    /// The line under the status while values may be synthetic.
    fn banner(&self) -> Option<String> {
        let s = &self.state;
        if s.test_mode_on() {
            let m = s.test_mode().unwrap_or(TestModeState::On);
            return Some(test_mode_banner(
                m,
                s.test_expires(),
                s.now,
                s.test_status(),
            ));
        }
        let left = s.leftover_nodes();
        if s.test_mode() == Some(TestModeState::Off) && !left.is_empty() {
            return Some(format!(
                "Test mode ended, but {} may still hold test values \u{b7} {}",
                left.join(", "),
                s.test_status().unwrap_or("")
            ));
        }
        None
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        self.ui.hits.clear();
        self.ui.table = Rect::default();
        self.ui.panel = Rect::default();
        for p in [PlotId::H, PlotId::V, PlotId::Pos, PlotId::Int, PlotId::Fft] {
            self.plot_mut(p).forget_area();
        }
        self.state.tune.trajectory_plot.forget_area();
        self.state.tune.spectrum_plot.forget_area();
        if area.height < 5 || area.width < 20 {
            put(
                frame,
                area.x,
                area.y,
                area.width,
                "terminal too small",
                fg(theme::WARN),
            );
            return;
        }
        let banner = self.banner();
        let tune = self.state.view == View::Tune;
        self.top_chips(frame, Rect { height: 1, ..area });
        let rows = if tune {
            let notice = self
                .state
                .ops
                .fresh_message(self.state.now)
                .filter(|_| !self.tune_layer().modal());
            if let Some(text) = notice {
                put(frame, area.x, area.y + 1, area.width, text, fg(theme::FG));
            }
            1 + u16::from(notice.is_some())
        } else {
            self.orbit_chips(
                frame,
                Rect {
                    y: area.y + 1,
                    height: 1,
                    ..area
                },
            );
            self.status_row(
                frame,
                Rect {
                    y: area.y + 2,
                    height: 1,
                    ..area
                },
            );
            3
        };
        let head = rows + u16::from(banner.is_some());
        if let Some(b) = &banner {
            let style = Style::default()
                .fg(theme::INK)
                .bg(theme::WARN)
                .add_modifier(Modifier::BOLD);
            let row = Rect {
                y: area.y + rows,
                height: 1,
                ..area
            };
            ui::clear(frame, row, theme::WARN);
            put(frame, row.x, row.y, row.width, b, style);
        }
        let body = Rect {
            y: area.y + head,
            height: area.height - head,
            ..area
        };
        let panel = self.state.panel.filter(|_| !tune);
        let panel_w = if panel.is_some() {
            PANEL_MAX.min(body.width / 2)
        } else {
            0
        };
        let main = Rect {
            width: body.width - panel_w,
            ..body
        };
        let side = Rect {
            x: body.x + main.width,
            width: panel_w,
            ..body
        };
        match self.state.view {
            View::Overview => overview::render(&mut self.state, &mut self.ui, frame, main),
            View::Tbt => tbt::render(&mut self.state, &mut self.ui, frame, main),
            View::Donut => donut_ui::render(&mut self.state, frame, main),
            View::Tune => tune::render(
                &mut self.state.tune,
                &self.state.feed,
                self.state.now,
                &mut self.ui,
                frame,
                main,
            ),
        }
        if let Some(p) = panel {
            panels::render(&mut self.state, &mut self.ui, frame, side, p);
        }
        if let Some(i) = &self.state.controls.input {
            dialog::render_prompt(i, frame, body);
        }
        if let Some(d) = &self.state.controls.dialog {
            dialog::render_dialog(d, &mut self.ui, frame, area);
        }
        self.ops_overlays(frame, area);
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_arm;
#[cfg(test)]
mod tests_donut;
#[cfg(test)]
mod tests_donut_feed;
#[cfg(test)]
mod tests_donut_ops;
#[cfg(test)]
mod tests_donut_paused;
#[cfg(test)]
mod tests_donut_text;
