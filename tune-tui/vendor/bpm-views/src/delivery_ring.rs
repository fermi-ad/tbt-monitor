//! Host the original Delivery Ring dashboard on a single-screen terminal.

use crate::views::dring::{
    state::View,
    tune::{
        recent::{Control, TurnRange, View as RecentView},
        Planes,
    },
    DringDashboard,
};
use crate::views::DashEvent;
use crate::widgets::{back_button, footer, help, top_bar};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use pv_registry::Handle;
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::Style,
    widgets::Paragraph,
    Frame,
};
use std::time::{Duration, Instant};
use tui_core::ScreenLike;

const TITLE: &str = "Delivery Ring";
type SaveDefaults = dyn Fn(StartPage, RecentView, Planes, usize) -> Result<(), String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartPage {
    #[default]
    Overview,
    Tune,
    Recent {
        range: Option<(u16, u16)>,
        depth: Option<usize>,
    },
    Saved,
    Settings,
}

pub struct DeliveryRingScreen {
    dashboard: DringDashboard,
    back_rect: Rect,
    help_rect: Rect,
    help_open: bool,
    help_scroll: u16,
    help_max_scroll: u16,
    quit: bool,
    save_defaults: Option<Box<SaveDefaults>>,
    preferences_notice: Option<(Instant, String)>,
}

impl DeliveryRingScreen {
    pub fn new(registry: &Handle, page: StartPage) -> Self {
        let mut dashboard = DringDashboard::new(registry);
        if page != StartPage::Overview {
            dashboard.state.show_view(View::Tune, registry);
            match page {
                StartPage::Overview | StartPage::Tune => {}
                StartPage::Recent { range, depth } => {
                    let recent = &mut dashboard.state.tune.recent;
                    recent.enter();
                    recent.control(Control::View(RecentView::Trajectory));
                    if let Some((start, end)) = range {
                        let valid = TurnRange::FIRST_1000;
                        if valid.start <= start && start <= end && end <= valid.end {
                            recent.control(Control::Range(TurnRange { start, end }));
                        }
                    }
                    if let Some(depth) = depth {
                        recent.limit = depth.clamp(1, 200);
                    }
                }
                StartPage::Saved | StartPage::Settings => {
                    let key = if page == StartPage::Saved { 'h' } else { 's' };
                    dashboard.handle_event(
                        &Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE)),
                        registry,
                    );
                }
            }
        }
        Self {
            dashboard,
            back_rect: Rect::default(),
            help_rect: Rect::default(),
            help_open: false,
            help_scroll: 0,
            help_max_scroll: 0,
            quit: false,
            save_defaults: None,
            preferences_notice: None,
        }
    }

    pub fn with_save_defaults(
        mut self,
        save: impl Fn(StartPage, RecentView, Planes, usize) -> Result<(), String> + 'static,
    ) -> Self {
        self.save_defaults = Some(Box::new(save));
        self
    }

    pub fn restore_plot_preferences(&mut self, view: RecentView, planes: Planes) {
        let tune = &mut self.dashboard.state.tune;
        tune.recent.control(Control::View(view));
        tune.set_planes(planes);
    }

    pub fn with_vertical_minimum(mut self, minimum: usize) -> Self {
        let recent = &mut self.dashboard.state.tune.recent;
        recent.set_vertical_minimum(minimum);
        self
    }

    fn save_display_defaults(&mut self) -> bool {
        let Some(save) = self.save_defaults.as_ref() else {
            return false;
        };
        let state = &self.dashboard.state;
        let tune = &state.tune;
        let page = if state.view != View::Tune {
            StartPage::Overview
        } else if tune.recent.open {
            StartPage::Recent {
                range: Some((tune.recent.range.start, tune.recent.range.end)),
                depth: Some(tune.recent.limit),
            }
        } else if tune.browser.open {
            StartPage::Saved
        } else if tune.editor.open {
            StartPage::Settings
        } else {
            StartPage::Tune
        };
        let vertical_minimum = tune.recent.vertical_minimum();
        let message = match save(page, tune.recent.view, tune.planes(), vertical_minimum) {
            Ok(()) => "Saved personal display defaults".to_owned(),
            Err(error) => format!("Could not save display defaults · {error}"),
        };
        self.preferences_notice = Some((Instant::now(), message));
        true
    }

    /// Whether the active page has received data for a diagnostic snapshot.
    pub fn ready(&self) -> bool {
        let state = &self.dashboard.state;
        let tune = &state.tune;
        if state.view != View::Tune {
            return state.feed.first_data_logged;
        }
        if tune.recent.open {
            return tune.recent.visible().is_some();
        }
        if tune.browser.open {
            return tune.browser.saved_loaded;
        }
        if tune.editor.open {
            return tune.accepted.is_some();
        }
        tune.result.is_some()
    }

    fn open_help(&mut self) {
        self.help_open = true;
        self.help_scroll = 0;
    }

    fn handle_help_event(&mut self, event: &Event) {
        let max = self.help_max_scroll;
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if help::is_help_key(key) || key.code == KeyCode::Esc {
                    self.help_open = false;
                } else if let Some(scroll) = help::scroll_key(key.code, self.help_scroll, max) {
                    self.help_scroll = scroll;
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::Down(_) => self.help_open = false,
                MouseEventKind::ScrollDown => self.help_scroll = (self.help_scroll + 1).min(max),
                MouseEventKind::ScrollUp => self.help_scroll = self.help_scroll.saturating_sub(1),
                _ => {}
            },
            _ => {}
        }
    }
}

impl ScreenLike for DeliveryRingScreen {
    fn handle_event(&mut self, event: Event, registry: &Handle) {
        if self.help_open {
            self.handle_help_event(&event);
            return;
        }
        if let Event::Key(key) = &event {
            if key.code == KeyCode::F(1)
                || (key.code == KeyCode::Char('?') && !self.dashboard.wants_text())
            {
                self.open_help();
                return;
            }
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Char('s')
                && key.modifiers == KeyModifiers::CONTROL
                && self.dashboard.accepts_display_shortcut()
                && self.save_display_defaults()
            {
                return;
            }
        }
        if let Event::Mouse(mouse) = &event {
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                if back_button::hit(self.back_rect, mouse.column, mouse.row) {
                    self.quit = true;
                    return;
                }
                if help::hit(self.help_rect, mouse.column, mouse.row) {
                    self.open_help();
                    return;
                }
            }
        }
        let consumed = self.dashboard.handle_event(&event, registry);
        if self.dashboard.take_help_request() {
            self.open_help();
        }
        if consumed == DashEvent::NotConsumed {
            if let Event::Key(key) = event {
                if key.kind == KeyEventKind::Press
                    && matches!(key.code, KeyCode::Esc | KeyCode::Backspace)
                {
                    self.quit = true;
                }
            }
        }
    }

    fn tick(&mut self, registry: &Handle) -> bool {
        let expired = self
            .preferences_notice
            .as_ref()
            .is_some_and(|(time, _)| time.elapsed() > Duration::from_secs(4));
        if expired {
            self.preferences_notice = None;
        }
        self.dashboard.tick(registry) || expired
    }

    fn render(&mut self, frame: &mut Frame, area: Rect) {
        crate::theme::background(frame, area);
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(area);
        top_bar::render(frame, rows[0], TITLE, None);
        self.back_rect = back_button::render(frame, rows[0]);
        self.help_rect = help::button(frame, self.back_rect.x.saturating_sub(1), rows[0].y);
        self.dashboard.render(frame, rows[1]);
        if let Some((_, message)) = &self.preferences_notice {
            frame.render_widget(
                Paragraph::new(message.as_str()).style(Style::default().fg(crate::theme::FG)),
                rows[2],
            );
        } else {
            footer::render(frame, rows[2], self.dashboard.footer_hints());
        }
        if self.help_open {
            let help_rows = crate::machine_help::help_rows(bpm_registry::SystemId::Dring);
            self.help_max_scroll = help::max_scroll(help_rows, area);
            self.help_scroll = self.help_scroll.min(self.help_max_scroll);
            help::render(
                frame,
                area,
                "Help — Delivery Ring",
                help_rows,
                self.help_scroll,
            );
        }
        crate::injection_receipts::verify(frame.buffer_mut());
    }

    fn title(&self) -> String {
        TITLE.into()
    }

    fn wants_quit(&self) -> bool {
        self.quit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::MouseEvent;
    use pv_registry::Registry;
    use ratatui::{backend::TestBackend, Terminal};
    use std::{cell::Cell, rc::Rc};

    fn key(screen: &mut DeliveryRingScreen, registry: &Handle, code: KeyCode) {
        screen.handle_event(
            Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            registry,
        );
    }

    fn click(screen: &mut DeliveryRingScreen, registry: &Handle, label: &str) {
        let mut terminal = Terminal::new(TestBackend::new(130, 39)).unwrap();
        terminal
            .draw(|frame| screen.render(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        for row in 0..buffer.area.height {
            let text: String = (0..buffer.area.width)
                .map(|column| buffer[(column, row)].symbol())
                .collect();
            if let Some((before, _)) = text.split_once(label) {
                screen.handle_event(
                    Event::Mouse(MouseEvent {
                        kind: MouseEventKind::Down(MouseButton::Left),
                        column: before.chars().count() as u16,
                        row,
                        modifiers: KeyModifiers::NONE,
                    }),
                    registry,
                );
                return;
            }
        }
        panic!("Missing button {label}");
    }

    #[test]
    fn overview_reaches_original_tune_turn_ranges_and_depth() {
        let _tier = crate::test_env::tier(false);
        let _drawing = crate::test_env::drawing();
        let registry = Registry::spawn_for(([127, 0, 0, 1], 0).into());
        let saved = Rc::new(Cell::new(None));
        let mut screen = DeliveryRingScreen::new(&registry, StartPage::Overview)
            .with_vertical_minimum(28)
            .with_save_defaults({
                let saved = Rc::clone(&saved);
                move |page, view, planes, vertical_minimum| {
                    saved.set(Some((page, view, planes, vertical_minimum)));
                    Ok(())
                }
            });

        click(&mut screen, &registry, "TUNE");
        click(&mut screen, &registry, "Recent injections");
        assert_eq!(screen.dashboard.state.tune.recent.vertical_minimum(), 28);
        assert_eq!(
            screen.dashboard.state.tune.recent.range,
            TurnRange::STANDARD
        );
        click(&mut screen, &registry, "Tune/turn");
        assert_eq!(
            screen.dashboard.state.tune.recent.view,
            RecentView::Trajectory
        );
        click(&mut screen, &registry, "2–1000 (k)");
        assert_eq!(
            screen.dashboard.state.tune.recent.range,
            TurnRange::FIRST_1000
        );
        key(&mut screen, &registry, KeyCode::Char('s'));
        assert_eq!(
            screen.dashboard.state.tune.recent.range,
            TurnRange::STANDARD
        );
        key(&mut screen, &registry, KeyCode::Char('k'));
        assert_eq!(
            screen.dashboard.state.tune.recent.range,
            TurnRange::FIRST_1000
        );
        click(&mut screen, &registry, "N 20");
        screen.handle_event(Event::Paste("37".into()), &registry);
        key(&mut screen, &registry, KeyCode::Enter);
        assert_eq!(screen.dashboard.state.tune.recent.limit, 37);
        click(&mut screen, &registry, "Archived fits (a)");
        screen.handle_event(
            Event::Key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT)),
            &registry,
        );
        screen.handle_event(Event::Paste("33".into()), &registry);
        key(&mut screen, &registry, KeyCode::Enter);
        screen.handle_event(
            Event::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)),
            &registry,
        );
        assert_eq!(
            saved.get(),
            Some((
                StartPage::Recent {
                    range: Some((2, 1000)),
                    depth: Some(37)
                },
                RecentView::Trajectory,
                Planes::Both,
                33,
            ))
        );
        key(&mut screen, &registry, KeyCode::End);
        assert!(screen.dashboard.state.tune.recent.open);
        key(&mut screen, &registry, KeyCode::Esc);
        assert!(!screen.wants_quit());
        assert!(!screen.dashboard.state.tune.recent.open);
    }
}
