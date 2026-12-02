//! Delivery Ring terminal loop from the BPM Hub, using its graphics protocol.
use std::{
    io::Write,
    time::{Duration, Instant},
};

use anyhow::Result;
use crossterm::event;
use tui_core::App;
use tui_term::term;

use crate::feed;

pub fn open(app: &mut App) -> Result<()> {
    let mut terminal = term::init()?;
    let kit = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tui_core::stderr_capture::restore_stderr();
        kit(info);
    }));
    term::exit_on_signals();

    let result = (|| {
        let (mode, cell, caps) = term::probe_graphics();
        tui_gfx::set_mode(mode, cell);
        if caps.pixel_mouse {
            write!(terminal.backend_mut(), "\x1b[?1016h")?;
            terminal.backend_mut().flush()?;
        }
        if let Some(rate) = std::env::var("TUNE_TUI_IMAGE_KBPS")
            .ok()
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|rate| rate.is_finite() && *rate > 0.0)
        {
            tui_gfx::set_rate(rate);
        }
        tui_gfx::set_caps(caps.clone());
        run(app, &mut terminal, &caps)
    })();
    let restore = term::restore();
    tui_core::stderr_capture::restore_stderr();
    result.and(restore)
}

/// How long after a resize the terminal is asked for the cell size (a
/// dragged window sends many).
const RESIZE_SETTLE: Duration = Duration::from_millis(150);

/// A terminal event as the screens want it: pixel mouse reports (1016)
/// back to cells, the pixel kept for `tui_gfx::pointer_px`.
fn to_cells(ev: event::Event, caps: &tui_gfx::tier::Caps) -> event::Event {
    match ev {
        event::Event::Mouse(m) if caps.pixel_mouse => {
            let (m, px) = tui_gfx::tier::pixel_mouse(m, tui_gfx::cell_px());
            tui_gfx::set_pointer_px(Some(px));
            event::Event::Mouse(m)
        }
        ev => ev,
    }
}

/// Draw one frame: inside synchronized output when the terminal has it,
/// the frame's images after ratatui's cells, then anything queued for the
/// terminal (an OSC 52 clipboard write). True when changed pictures were
/// held back for the link: draw again soon.
fn draw(app: &mut App, terminal: &mut term::Term, caps: &tui_gfx::tier::Caps) -> Result<bool> {
    use std::io::Write;
    fn out(t: &mut term::Term) -> &mut dyn Write {
        t.backend_mut()
    }
    // `?2026l` goes out on every path, an error in the frame too.
    let held = tui_term::term::synced(caps.sync, terminal, out, |t| -> Result<bool> {
        tui_gfx::begin_frame();
        app.render(t)?;
        Ok(tui_gfx::flush(t.backend_mut())?)
    })?;
    let out = terminal.backend_mut();
    for w in bpm_views::term_out::take_writes() {
        out.write_all(w.as_bytes())?;
    }
    out.flush()?;
    if let Err(error) = bpm_views::injection_receipts::flushed() {
        tracing::warn!("Could not record injection frame: {error}");
    }
    Ok(held)
}

fn run(app: &mut App, terminal: &mut term::Term, caps: &tui_gfx::tier::Caps) -> Result<()> {
    const FRAME_BUDGET: Duration = Duration::from_millis(33); // ~30 FPS cap
    let mut dirty = true;
    let mut last_render = Instant::now() - FRAME_BUDGET;
    // When to ask the terminal for the cell size again (after a resize).
    let mut cell_query: Option<Instant> = None;

    // When something last changed (the poll slows after a quiet second).
    let mut changed = Instant::now();
    // Every event through tui_core::EscJoin (feed.rs): a mouse report split
    // after its ESC is one mouse event, not Esc and keys.
    let mut feed = feed::Feed::default();

    loop {
        let now = Instant::now();
        if dirty {
            changed = now;
        }
        // With nothing to draw, sleep a poll: the loop used to spin a core.
        let mut until = feed::next_wake(now, dirty, last_render, FRAME_BUDGET, now - changed);
        if let Some(t) = cell_query {
            until = until.min(t);
        }
        if let Some(d) = feed.deadline() {
            until = until.min(d);
        }
        if event::poll(until.saturating_duration_since(Instant::now()))? {
            // The whole burst, then the screens.
            loop {
                let ev = event::read()?;
                if let event::Event::Resize(..) = ev {
                    // The terminal may have cleared its images: all go again.
                    tui_gfx::invalidate();
                    cell_query = Some(Instant::now() + RESIZE_SETTLE);
                }
                feed.push(ev, Instant::now());
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        feed.deliver(Instant::now(), |ev| {
            app.handle_event(to_cells(ev, caps));
            dirty = true;
            app.should_quit
        });
        // After the last resize of a burst, ask for the cell's size (a new
        // font size changes it; the kernel's figures are not to be trusted
        // in a container). Pictures only: text needs no pixels.
        if cell_query.is_some_and(|t| Instant::now() >= t) {
            cell_query = None;
            if caps.images {
                if let (Some(c), _) = tui_term::term::query_cell() {
                    tui_gfx::set_cell_px(c);
                }
                tui_gfx::invalidate();
                dirty = true;
            }
        }
        if app.pending_refresh {
            app.pending_refresh = false;
            dirty = true;
        }
        if app.tick() {
            dirty = true;
        }
        if dirty && last_render.elapsed() >= FRAME_BUDGET {
            let held = draw(app, terminal, caps)?;
            last_render = Instant::now();
            dirty = held;
        }
        if app.should_quit {
            break;
        }
    }
    Ok(())
}
