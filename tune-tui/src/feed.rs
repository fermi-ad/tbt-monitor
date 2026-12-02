//! The loop's event path and its wake-up time, apart from the terminal so
//! they can be tested.
//!
//! Every terminal event goes through [`tui_core::EscJoin`]. Over ssh or
//! `podman`/`docker attach` a mouse report can be split after its ESC and
//! arrive as Esc and then `[<0;60;20m` as typed keys: on the Delivery Ring
//! page that `m` toggles the FFT gaps, on the Booster TBT view the gaps,
//! and `[`, `<` and the digits move things. Joined, the screens get the one
//! mouse event the terminal sent.

use crossterm::event::Event;
use std::time::{Duration, Instant};
use tui_core::EscJoin;

#[derive(Default)]
pub struct Feed {
    join: EscJoin,
    ready: Vec<Event>,
}

impl Feed {
    /// One event as crossterm read it.
    pub fn push(&mut self, ev: Event, now: Instant) {
        self.join.push(ev, now, &mut self.ready);
    }

    /// When a held Esc must be let go if nothing follows it.
    pub fn deadline(&self) -> Option<Instant> {
        self.join.deadline()
    }

    /// Hand every ready event to `deliver`, a held Esc whose wait is over
    /// too, until `deliver` says stop (the app quits).
    pub fn deliver(&mut self, now: Instant, mut deliver: impl FnMut(Event) -> bool) {
        self.join.expire(now, &mut self.ready);
        for ev in self.ready.drain(..) {
            if deliver(ev) {
                break;
            }
        }
    }
}

/// When the loop wakes next: when a waiting frame may be drawn, never later
/// than one poll (10 ms, 50 ms after a quiet second) so the screens keep
/// draining their data, and with nothing to draw not sooner either.
pub fn next_wake(
    now: Instant,
    dirty: bool,
    last_render: Instant,
    budget: Duration,
    quiet: Duration,
) -> Instant {
    let draw_at = dirty.then_some(last_render + budget);
    tui_term::wake_at(now, draw_at, tui_term::poll_for(quiet))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEventKind,
    };
    use pv_registry::{Handle, Registry};
    use ratatui::layout::Rect;
    use ratatui::Frame;
    use std::sync::{Arc, Mutex};
    use tui_core::{App, ScreenLike};

    /// A screen that keeps what it was given.
    struct Recorder(Arc<Mutex<Vec<Event>>>);
    impl ScreenLike for Recorder {
        fn handle_event(&mut self, ev: Event, _: &Handle) {
            self.0.lock().unwrap().push(ev);
        }
        fn tick(&mut self, _: &Handle) -> bool {
            false
        }
        fn render(&mut self, _: &mut Frame, _: Rect) {}
    }

    fn app() -> (App, Arc<Mutex<Vec<Event>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let screen: Box<dyn ScreenLike> = Box::new(Recorder(got.clone()));
        let app = App::new(screen, Registry::spawn(), Box::new(|_, _| None));
        (app, got)
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        })
    }

    /// A left-button release at column 60, row 20 in SGR, as it arrives
    /// split: Esc, then the rest as typed characters.
    fn split_release() -> Vec<Event> {
        std::iter::once(key(KeyCode::Esc))
            .chain("[<0;60;20m".chars().map(|c| key(KeyCode::Char(c))))
            .collect()
    }

    /// The loop's path: each event pushed as read, then delivered to the
    /// app, at `then`.
    fn run(app: &mut App, evs: Vec<Event>, now: Instant, then: Instant) {
        let mut feed = Feed::default();
        for ev in evs {
            feed.push(ev, now);
        }
        feed.deliver(then, |ev| {
            app.handle_event(ev);
            app.should_quit
        });
    }

    #[test]
    fn a_split_mouse_report_reaches_the_screen_as_one_mouse_event() {
        let (mut app, got) = app();
        let t = Instant::now();
        run(&mut app, split_release(), t, t + Duration::from_millis(100));
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        match &got[0] {
            Event::Mouse(m) => {
                assert_eq!(m.kind, MouseEventKind::Up(MouseButton::Left));
                assert_eq!((m.column, m.row), (59, 19));
            }
            ev => panic!("a key reached the screen: {ev:?}"),
        }
    }

    #[test]
    fn the_report_is_joined_before_its_wait_is_over() {
        let (mut app, got) = app();
        let t = Instant::now();
        run(&mut app, split_release(), t, t);
        let got = got.lock().unwrap();
        assert!(
            got.iter().all(|e| matches!(e, Event::Mouse(_))) && got.len() == 1,
            "{got:?}"
        );
    }

    #[test]
    fn a_lone_esc_waits_then_goes_through() {
        let (mut app, got) = app();
        let mut feed = Feed::default();
        let t = Instant::now();
        feed.push(key(KeyCode::Esc), t);
        let wait = feed
            .deadline()
            .expect("a held Esc sets the poll's deadline");
        feed.deliver(t, |ev| {
            app.handle_event(ev);
            false
        });
        assert!(got.lock().unwrap().is_empty(), "held for the rest");
        feed.deliver(wait, |ev| {
            app.handle_event(ev);
            false
        });
        assert_eq!(*got.lock().unwrap(), vec![key(KeyCode::Esc)]);
        assert!(feed.deadline().is_none());
    }

    #[test]
    fn keys_typed_after_esc_still_arrive_as_keys() {
        let (mut app, got) = app();
        let t = Instant::now();
        let typed = vec![key(KeyCode::Esc), key(KeyCode::Char('m'))];
        run(&mut app, typed.clone(), t, t);
        assert_eq!(*got.lock().unwrap(), typed);
    }

    #[test]
    fn delivery_stops_when_the_app_quits() {
        let (mut app, got) = app();
        let t = Instant::now();
        let ctrl_q = Event::Key(KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        });
        run(&mut app, vec![ctrl_q, key(KeyCode::Char('m'))], t, t);
        assert!(app.should_quit);
        assert!(got.lock().unwrap().is_empty(), "nothing after the quit");
    }

    /// A bracketed paste as it arrives split over ssh: Esc alone, then
    /// `[200~` and the text as typed keys (a line break an Enter), then
    /// Esc and `[201~`.
    fn split_paste(text: &str) -> Vec<Event> {
        let typed = |s: &str| s.chars().map(|c| key(KeyCode::Char(c))).collect::<Vec<_>>();
        let mut v = vec![key(KeyCode::Esc)];
        v.extend(typed("[200~"));
        v.extend(text.chars().map(|c| match c {
            '\r' => key(KeyCode::Enter),
            c => key(KeyCode::Char(c)),
        }));
        v.push(key(KeyCode::Esc));
        v.extend(typed("[201~"));
        v
    }

    #[test]
    fn a_split_paste_reaches_the_screen_as_one_paste() {
        let (mut app, got) = app();
        let t = Instant::now();
        // `m` and digits act on the pages as keys; a line break is Enter.
        run(
            &mut app,
            split_paste("m2\r0"),
            t,
            t + Duration::from_secs(1),
        );
        assert_eq!(
            *got.lock().unwrap(),
            vec![Event::Paste("m2\n0".into())],
            "one paste: no Esc, no Enter, no keys"
        );
    }

    #[test]
    fn with_nothing_to_draw_the_loop_sleeps_a_poll() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let long_ago = t - Duration::from_secs(5);
        // Nothing to draw: one poll from now, never "at once".
        assert_eq!(next_wake(t, false, long_ago, ms(33), ms(0)), t + ms(10));
        assert_eq!(next_wake(t, false, long_ago, ms(33), ms(1500)), t + ms(50));
        // A frame waiting: when it may go, at once once that has passed.
        assert_eq!(
            next_wake(t, true, long_ago, ms(33), ms(0)),
            long_ago + ms(33)
        );
        assert_eq!(next_wake(t, true, t - ms(30), ms(33), ms(0)), t + ms(3));
        assert_eq!(next_wake(t, true, t, ms(33), ms(0)), t + ms(10));
    }
}
