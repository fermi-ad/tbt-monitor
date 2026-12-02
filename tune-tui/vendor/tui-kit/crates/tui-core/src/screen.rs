//! Screen trait + Navigation enum. Each screen is a fixed-layout page the App
//! swaps to/from based on user navigation.

use crossterm::event::Event;
use pv_registry::Handle;
use ratatui::layout::Rect;
use ratatui::Frame;

/// A navigation intent emitted by a screen and applied by the App via the
/// injected `ScreenFactory`; what an index opens is the app's (a laser wire
/// hub's station, bpm-hub's machine).
#[derive(Debug, Clone, PartialEq)]
pub enum Navigation {
    /// Open the app's screen for the item at this index.
    Open(usize),
    /// One level back (an app without a back-stack treats it as `Home`).
    Back,
    /// Return to the anchor screen.
    Home,
}

pub trait ScreenLike {
    fn handle_event(&mut self, ev: Event, registry: &Handle);
    fn tick(&mut self, registry: &Handle) -> bool;
    fn render(&mut self, frame: &mut Frame, area: Rect);
    fn title(&self) -> String {
        String::new()
    }
    fn pop_navigation(&mut self) -> Option<Navigation> {
        None
    }
    /// True once the screen wants the app to exit (e.g. a clicked quit
    /// button, which no key-based global matcher can see).
    fn wants_quit(&self) -> bool {
        false
    }
    /// Bytes for the terminal itself, written after the next frame (an
    /// OSC 52 clipboard write). Taken once.
    fn take_terminal_write(&mut self) -> Option<String> {
        None
    }
    fn set_paused(&mut self, _paused: bool) {}
    /// Called before the screen is hidden (stashed). Drop subscriptions here.
    fn on_stash(&mut self, _registry: &Handle) {}
    /// Called when a stashed screen is shown again. Re-acquire subscriptions.
    fn on_resume(&mut self, _registry: &Handle) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubScreen {
        nav: Option<Navigation>,
    }
    impl ScreenLike for StubScreen {
        fn handle_event(&mut self, _ev: Event, _r: &Handle) {}
        fn tick(&mut self, _r: &Handle) -> bool {
            false
        }
        fn render(&mut self, _f: &mut Frame, _a: Rect) {}
        fn pop_navigation(&mut self) -> Option<Navigation> {
            self.nav.take()
        }
    }

    #[test]
    fn navigation_variants_match() {
        assert_eq!(Navigation::Open(3), Navigation::Open(3));
        assert_ne!(Navigation::Open(3), Navigation::Open(4));
        assert_ne!(Navigation::Home, Navigation::Open(0));
        assert_ne!(Navigation::Back, Navigation::Home);
    }

    #[test]
    fn trait_clears_nav_after_pop() {
        let mut s = StubScreen {
            nav: Some(Navigation::Home),
        };
        let r: &mut dyn ScreenLike = &mut s;
        assert_eq!(r.pop_navigation(), Some(Navigation::Home));
        assert!(r.pop_navigation().is_none());
    }
}
