//! Global key matcher — runs before per-screen dispatch in App::handle_event.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Global {
    Quit,
    Refresh,
    None,
}

pub fn match_global(ev: &Event) -> Global {
    if let Event::Key(KeyEvent {
        code, modifiers, ..
    }) = ev
    {
        if *code == KeyCode::Char('q') && modifiers.contains(KeyModifiers::CONTROL) {
            return Global::Quit;
        }
        if *code == KeyCode::F(5) {
            return Global::Refresh;
        }
        if *code == KeyCode::Char('r') && modifiers.contains(KeyModifiers::CONTROL) {
            return Global::Refresh;
        }
    }
    Global::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

    fn ev(code: KeyCode, mods: KeyModifiers) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        })
    }

    #[test]
    fn ctrl_q_is_quit() {
        assert_eq!(
            match_global(&ev(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            Global::Quit
        );
    }
    #[test]
    fn f5_is_refresh() {
        assert_eq!(
            match_global(&ev(KeyCode::F(5), KeyModifiers::NONE)),
            Global::Refresh
        );
    }
    #[test]
    fn ctrl_r_is_refresh() {
        assert_eq!(
            match_global(&ev(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Global::Refresh
        );
    }
    #[test]
    fn bare_q_is_none() {
        assert_eq!(
            match_global(&ev(KeyCode::Char('q'), KeyModifiers::NONE)),
            Global::None
        );
    }
    #[test]
    fn resize_event_is_none() {
        assert_eq!(match_global(&Event::Resize(80, 24)), Global::None);
    }
}
