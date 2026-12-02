//! Tests that change process-wide environment variables (the export
//! directory) hold this lock for as long as the change lasts, so `cargo test`
//! can run them on several threads.

use std::sync::{Mutex, MutexGuard};

static ENV: Mutex<()> = Mutex::new(());

/// Held until dropped; a test that panicked while holding it does not
/// poison the others.
pub fn lock() -> MutexGuard<'static, ()> {
    ENV.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    static GFX_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The graphics lock (`dense_plot::tests::GFX`), taken unless this thread
/// already holds it. Pages draw pixel plots and Copy queues a terminal write,
/// both through `tui_gfx`'s process-wide state, so a draw or a Copy must not
/// overlap a test that switches the graphics mode or counts writes.
pub(crate) struct Gfx(Option<MutexGuard<'static, ()>>);

pub(crate) fn gfx() -> Gfx {
    if GFX_HELD.with(|h| h.get()) {
        return Gfx(None);
    }
    let g = crate::widgets::dense_plot::tests::GFX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    GFX_HELD.with(|h| h.set(true));
    Gfx(Some(g))
}

impl Drop for Gfx {
    fn drop(&mut self) {
        if self.0.is_some() {
            GFX_HELD.with(|h| h.set(false));
        }
    }
}

thread_local! {
    static TIER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// This thread's tier, if a test chose one (`pixels`, `tier`): what
/// `widgets::donut::available` answers in tests instead of the process-wide
/// mode, so a pixel-tier test needs the graphics lock only while it draws
/// and never holds every other test's draws up for its whole length.
pub(crate) fn tier_override() -> Option<bool> {
    TIER.with(|t| t.get())
}

/// The pixel tier for one test (this thread only); the tier before when
/// dropped.
pub(crate) struct Pixels(Option<bool>);

pub(crate) fn pixels() -> Pixels {
    tier(true)
}

/// The pixel tier (`true`) or the text tier for this thread, for a test
/// that runs in both.
pub(crate) fn tier(pixels: bool) -> Pixels {
    Pixels(TIER.with(|t| t.replace(Some(pixels))))
}

impl Drop for Pixels {
    fn drop(&mut self) {
        let prev = self.0;
        TIER.with(|t| t.set(prev));
    }
}

/// For one draw: the graphics lock, and the process-wide mode set to this
/// thread's tier (kitty with 10x20 cells for pixels), text again after.
/// A thread with no tier draws in whatever mode the lock's holder left,
/// which is text unless it set kitty itself.
pub(crate) struct Drawing(#[allow(dead_code)] Gfx, bool);

pub(crate) fn drawing() -> Drawing {
    let g = gfx();
    let set = match tier_override() {
        Some(true) => {
            tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
            true
        }
        Some(false) => {
            tui_gfx::set_mode(tui_gfx::Mode::Text, None);
            false
        }
        None => false,
    };
    Drawing(g, set)
}

impl Drop for Drawing {
    fn drop(&mut self) {
        if self.1 {
            tui_gfx::set_mode(tui_gfx::Mode::Text, None);
        }
    }
}
