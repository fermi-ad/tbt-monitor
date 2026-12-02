//! Top-level app holding the current screen + registry handle + navigation glue.

use crate::globals::{match_global, Global};
use crate::screen::{Navigation, ScreenLike};
use crate::stderr_capture::ErrorFeed;
use crossterm::event::Event;
use pv_registry::Handle;
use ratatui::backend::Backend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

/// Turns a `Navigation` intent into the next screen. Injected by the binary so
/// `tui-core` doesn't need to depend on `bpm-views`. Returning `None` leaves the
/// current screen in place (the intent is ignored).
/// Below this the screens are not drawn (see `App::render`).
pub const MIN_WIDTH: u16 = 20;
pub const MIN_HEIGHT: u16 = 6;

pub type ScreenFactory = Box<dyn FnMut(Navigation, &Handle) -> Option<Box<dyn ScreenLike>>>;

pub struct App {
    pub screen: Box<dyn ScreenLike>,
    pub registry: Handle,
    pub should_quit: bool,
    pub pending_refresh: bool,
    /// Captured stderr (pvxs, EPICS, tracing; [`crate::stderr_capture`]).
    /// While it holds lines, the bottom row is an error bar instead of the
    /// raw writes tearing up the screen. `None`: no capture.
    pub errors: Option<ErrorFeed>,
    /// The feed's count at the last tick, to repaint on a new line.
    last_error_count: usize,
    /// Runs on every finished frame before it is written (a binary's colour
    /// downgrade for a 256- or 16-colour terminal, `tui_gfx::tier::downgrade`).
    pub finish: Option<fn(&mut ratatui::buffer::Buffer)>,
    factory: ScreenFactory,
}

impl App {
    pub fn new(screen: Box<dyn ScreenLike>, registry: Handle, factory: ScreenFactory) -> Self {
        Self {
            screen,
            registry,
            should_quit: false,
            pending_refresh: false,
            errors: None,
            last_error_count: 0,
            finish: None,
            factory,
        }
    }

    /// Handle a single terminal event. Returns true if a global consumed it.
    pub fn handle_event(&mut self, ev: Event) -> bool {
        let consumed = match match_global(&ev) {
            Global::Quit => {
                self.should_quit = true;
                true
            }
            Global::Refresh => {
                self.pending_refresh = true;
                // Refresh also dismisses the error bar.
                if let Some(feed) = &self.errors {
                    feed.clear();
                }
                true
            }
            Global::None => {
                self.screen.handle_event(ev, &self.registry);
                false
            }
        };
        if self.screen.wants_quit() {
            self.should_quit = true;
        }
        if let Some(nav) = self.screen.pop_navigation() {
            self.apply_navigation(nav);
        }
        consumed
    }

    pub fn tick(&mut self) -> bool {
        let mut dirty = self.screen.tick(&self.registry);
        if let Some(nav) = self.screen.pop_navigation() {
            self.apply_navigation(nav);
            dirty = true;
        }
        if let Some(feed) = &self.errors {
            let count = feed.count();
            if count != self.last_error_count {
                self.last_error_count = count;
                dirty = true;
            }
        }
        dirty
    }

    /// What the screen wants written to the terminal itself (see
    /// `ScreenLike::take_terminal_write`).
    pub fn take_terminal_write(&mut self) -> Option<String> {
        self.screen.take_terminal_write()
    }

    pub fn apply_navigation(&mut self, nav: Navigation) {
        if let Some(new_screen) = (self.factory)(nav, &self.registry) {
            self.screen = new_screen;
        }
    }

    pub fn render<B: Backend>(&mut self, term: &mut Terminal<B>) -> std::io::Result<()> {
        let bar = self
            .errors
            .as_ref()
            .and_then(|f| Some((f.latest()?, f.count())));
        let finish = self.finish;
        term.draw(|f| {
            self.draw_frame(f, bar.as_ref());
            if let Some(finish) = finish {
                finish(f.buffer_mut());
            }
        })?;
        Ok(())
    }

    fn draw_frame(&mut self, f: &mut ratatui::Frame, bar: Option<&(String, usize)>) {
        {
            let area = f.area();
            if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
                // Clipped to whatever fits; empty areas draw nothing.
                let msg = ratatui::widgets::Paragraph::new("window too small")
                    .wrap(ratatui::widgets::Wrap { trim: true });
                f.render_widget(msg, area);
                return;
            }
            let Some((latest, count)) = bar else {
                self.screen.render(f, area);
                return;
            };
            // The bar takes the bottom row; the screen gets the rest.
            let rows = area.height - 1;
            self.screen
                .render(f, Rect::new(area.x, area.y, area.width, rows));
            let line = Line::from(vec![
                Span::styled(
                    format!(" ⚠ {latest} "),
                    Style::default().fg(Color::Rgb(250, 30, 30)),
                ),
                Span::styled(
                    format!("({count} msgs · Ctrl-r dismiss)"),
                    Style::default().fg(Color::Rgb(96, 96, 96)),
                ),
            ]);
            f.render_widget(
                Paragraph::new(line).style(Style::default().bg(Color::Rgb(14, 16, 20))),
                Rect::new(area.x, area.y + rows, area.width, 1),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
    use ratatui::layout::Rect;
    use ratatui::Frame;

    struct StubScreen {
        title: String,
        nav: Option<Navigation>,
    }
    impl ScreenLike for StubScreen {
        fn handle_event(&mut self, _: Event, _: &Handle) {}
        fn tick(&mut self, _: &Handle) -> bool {
            false
        }
        fn render(&mut self, _: &mut Frame, _: Rect) {}
        fn title(&self) -> String {
            self.title.clone()
        }
        fn pop_navigation(&mut self) -> Option<Navigation> {
            self.nav.take()
        }
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        })
    }

    #[test]
    fn ctrl_q_sets_should_quit() {
        let registry = pv_registry::Registry::spawn();
        let stub: Box<dyn ScreenLike> = Box::new(StubScreen {
            title: "start".into(),
            nav: None,
        });
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(stub, registry, factory);
        let consumed = app.handle_event(key(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(consumed);
        assert!(app.should_quit);
    }

    #[test]
    fn open_station_navigation_swaps_screen() {
        let registry = pv_registry::Registry::spawn();
        let stub: Box<dyn ScreenLike> = Box::new(StubScreen {
            title: "stations".into(),
            nav: Some(Navigation::Open(1)),
        });
        let factory: ScreenFactory = Box::new(|nav, _r| match nav {
            Navigation::Open(1) => Some(Box::new(StubScreen {
                title: "station".into(),
                nav: None,
            })),
            _ => None,
        });
        let mut app = App::new(stub, registry, factory);
        // Any event triggers pop_navigation handling.
        app.handle_event(key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.screen.title(), "station");
    }

    #[test]
    fn home_navigation_returns_to_stations() {
        let registry = pv_registry::Registry::spawn();
        let stub: Box<dyn ScreenLike> = Box::new(StubScreen {
            title: "station".into(),
            nav: Some(Navigation::Home),
        });
        let factory: ScreenFactory = Box::new(|nav, _r| match nav {
            Navigation::Home => Some(Box::new(StubScreen {
                title: "stations".into(),
                nav: None,
            })),
            _ => None,
        });
        let mut app = App::new(stub, registry, factory);
        app.handle_event(key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.screen.title(), "stations");
    }

    /// Records the areas it was asked to draw.
    struct SizeProbe(std::rc::Rc<std::cell::RefCell<Vec<Rect>>>);
    impl ScreenLike for SizeProbe {
        fn handle_event(&mut self, _: Event, _: &Handle) {}
        fn tick(&mut self, _: &Handle) -> bool {
            false
        }
        fn render(&mut self, _: &mut Frame, area: Rect) {
            self.0.borrow_mut().push(area);
        }
    }

    #[test]
    fn a_window_too_small_to_use_says_so_instead_of_drawing_the_screen() {
        // Terminals report 0x0 or a few cells while starting and while a
        // window is dragged; screens laid out for 120x40 must not see that.
        use ratatui::backend::TestBackend;
        let seen = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(
            Box::new(SizeProbe(seen.clone())),
            pv_registry::Registry::spawn(),
            factory,
        );
        for w in 0..=MIN_WIDTH + 1 {
            for h in 0..=MIN_HEIGHT + 1 {
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                app.render(&mut term).unwrap();
                let text: String = term
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect();
                let drawn = seen.borrow_mut().drain(..).count() == 1;
                let usable = w >= MIN_WIDTH && h >= MIN_HEIGHT;
                assert_eq!(drawn, usable, "{w}x{h}");
                if !usable && w >= 1 && h >= 1 {
                    assert!(text.starts_with('w'), "{w}x{h}: {text:?}");
                }
                if !usable && w >= 16 && h >= 1 {
                    assert!(text.contains("window too small"), "{w}x{h}: {text:?}");
                }
            }
        }
    }

    struct QuittingScreen;
    impl ScreenLike for QuittingScreen {
        fn handle_event(&mut self, _: Event, _: &Handle) {}
        fn tick(&mut self, _: &Handle) -> bool {
            false
        }
        fn render(&mut self, _: &mut Frame, _: Rect) {}
        fn wants_quit(&self) -> bool {
            true
        }
    }

    #[test]
    fn screen_requesting_quit_sets_should_quit() {
        // A clicked "quit" button has no key event for match_global to see.
        let registry = pv_registry::Registry::spawn();
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(Box::new(QuittingScreen), registry, factory);
        app.handle_event(Event::Resize(80, 24));
        assert!(app.should_quit);
    }

    fn bottom_row(term: &Terminal<ratatui::backend::TestBackend>) -> String {
        let buf = term.backend().buffer();
        let w = buf.area.width as usize;
        let h = buf.area.height as usize;
        buf.content[(h - 1) * w..h * w]
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn error_bar_renders_on_bottom_row_and_ctrl_r_dismisses() {
        let registry = pv_registry::Registry::spawn();
        let areas = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(Box::new(SizeProbe(areas.clone())), registry, factory);
        let feed = crate::stderr_capture::ErrorFeed::default();
        feed.push_for_test("pvxs ERR: Unable to bind interface eno1");
        app.errors = Some(feed.clone());

        let mut term = Terminal::new(ratatui::backend::TestBackend::new(70, 6)).unwrap();
        app.render(&mut term).unwrap();
        let bottom = bottom_row(&term);
        assert!(bottom.contains("Unable to bind"), "bar missing: {bottom:?}");
        assert!(
            bottom.contains("Ctrl-r dismiss"),
            "hint missing: {bottom:?}"
        );
        // The screen gets the rows above the bar.
        assert_eq!(areas.borrow().last(), Some(&Rect::new(0, 0, 70, 5)));

        // A new line marks the app dirty even with an idle screen.
        feed.push_for_test("second line");
        assert!(app.tick());
        assert!(!app.tick());

        // Ctrl-r clears the feed; the next render has no bar.
        app.handle_event(key(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert_eq!(feed.count(), 0);
        app.render(&mut term).unwrap();
        assert!(!bottom_row(&term).contains("Unable to bind"));
        assert_eq!(areas.borrow().last(), Some(&Rect::new(0, 0, 70, 6)));
    }

    #[test]
    fn finish_runs_on_every_finished_frame() {
        // The binary's colour downgrade: the screen, the error bar and the
        // too-small message are all written through it.
        fn mark(b: &mut ratatui::buffer::Buffer) {
            for c in b.content.iter_mut() {
                c.fg = Color::Indexed(7);
            }
        }
        let registry = pv_registry::Registry::spawn();
        let areas = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(Box::new(SizeProbe(areas.clone())), registry, factory);
        app.finish = Some(mark);
        let all_marked = |t: &Terminal<ratatui::backend::TestBackend>| {
            t.backend()
                .buffer()
                .content
                .iter()
                .all(|c| c.fg == Color::Indexed(7))
        };
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(70, 6)).unwrap();
        app.render(&mut term).unwrap();
        assert!(all_marked(&term), "the screen");
        let feed = crate::stderr_capture::ErrorFeed::default();
        feed.push_for_test("pvxs ERR");
        app.errors = Some(feed);
        app.render(&mut term).unwrap();
        assert!(bottom_row(&term).contains("pvxs ERR"));
        assert!(all_marked(&term), "the error bar");
        let mut small = Terminal::new(ratatui::backend::TestBackend::new(10, 2)).unwrap();
        app.render(&mut small).unwrap();
        assert!(all_marked(&small), "window too small");
    }

    #[test]
    fn a_window_too_small_says_so_even_with_errors() {
        let registry = pv_registry::Registry::spawn();
        let areas = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(Box::new(SizeProbe(areas.clone())), registry, factory);
        let feed = crate::stderr_capture::ErrorFeed::default();
        feed.push_for_test("pvxs ERR");
        app.errors = Some(feed);
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(30, 4)).unwrap();
        app.render(&mut term).unwrap();
        assert!(areas.borrow().is_empty(), "the screen was drawn");
    }

    #[test]
    fn factory_returning_none_keeps_current_screen() {
        let registry = pv_registry::Registry::spawn();
        let stub: Box<dyn ScreenLike> = Box::new(StubScreen {
            title: "stay".into(),
            nav: Some(Navigation::Open(0)),
        });
        let factory: ScreenFactory = Box::new(|_n, _r| None);
        let mut app = App::new(stub, registry, factory);
        app.handle_event(key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.screen.title(), "stay");
    }
}
