//! Pixel graphics. Plots are drawn as images (tiny-skia) and shown through
//! the kitty graphics protocol (Ghostty, kitty, WezTerm), which rides an
//! ssh session as escape sequences: no X server, nothing forwarded.
//!
//! - Views draw into a [`paint::Canvas`] sized by [`canvas_px`] and hand it
//!   to [`show`]. With kitty graphics that queues an image for the frame;
//!   without it the canvas is drawn into the cells as half blocks (`▀`, two
//!   pixels a cell), so every view works on a plain xterm too. Line charts
//!   keep their braille drawing there instead (see `chart.rs`).
//! - After ratatui has written a frame, [`flush`] sends the images that
//!   changed, each placed over its cells and deletes the ones that went.
//!   Each new image gets a fresh id and replaces the old one only once it
//!   is up, so nothing flickers.
//! - Pictures are paced to the link: a write that blocks (over 8 ms) sets
//!   the allowed rate to 80% of what it carried, and fast writes give it
//!   back up to `PLOT_TUI_IMAGE_KBPS` (8192 KiB/s by default). A changed
//!   picture waits until the budget allows it, so a live chart over a slow
//!   ssh link updates less often (and 3D draws at half resolution) instead
//!   of backing up. A layout change is always sent at once.
//! - Opaque pictures (drawn on the terminal's background, once OSC 11 told
//!   it) go as zlib'd RGB; the rest as RGBA. PNG packs smaller but takes
//!   five times as long, which a live picture cannot wait for.
//! - Pictures are hashed and packed on worker threads ([`par`]): several
//!   pictures side by side, one big picture deflated in pieces.
//! - Images sit under cell backgrounds (kitty's z below
//!   [`kitty::BELOW_BACKGROUNDS`]): a box drawn over a chart, with its own
//!   background, covers the image the way it covers text.
pub mod camera;
pub mod colormap;
pub mod donut;
pub mod font;
pub mod kitty;
pub mod paint;
pub mod par;
pub mod prof;
pub mod shot;
pub mod tier;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Frame;
use tiny_skia::Pixmap;

pub use kitty::Spot;
pub use paint::Canvas;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Cells only: braille and half blocks.
    Text,
    /// Images through the kitty graphics protocol.
    Kitty,
}

struct State {
    mode: Mode,
    /// A cell in pixels (width, height).
    cell: (u32, u32),
    /// This frame's images, in the order they were drawn.
    frame: Vec<(Rect, Pixmap)>,
    /// Beside each: its version, when it was given one, and its hash once
    /// known (#42).
    frame_ver: Vec<(Option<u64>, Option<u64>)>,
    /// The last frame's versioned pictures (rect, version, hash), there to
    /// be used again rather than drawn and hashed again.
    prev: Vec<(Rect, u64, u64, Pixmap)>,
    /// What each slot shows on the terminal now.
    shown: Vec<kitty::Shown>,
    next_id: u32,
    /// Send everything again (after a resize or a clear).
    reset: bool,
    /// Bytes a second images may use, and when the next may go.
    rate: f64,
    next_ok: Option<Instant>,
    /// This frame's keyed images (strips), and what each key shows now.
    keyed_frame: Vec<KeyReq>,
    keyed_shown: Vec<(u64, KeyShown)>,
    /// The cap (`PLOT_TUI_IMAGE_KBPS`) and what the link was measured to
    /// carry (× 0.8) since a write blocked; the rate is the lower.
    cap: f64,
    link: Option<f64>,
    /// Bytes sent per encoding (the gallery's table).
    sent: [(usize, usize); 3],
    /// The background the terminal was told to use (OSC 11), so what a
    /// picture leaves see-through is the theme's colour; `None` until set.
    term_bg: Option<(u8, u8, u8)>,
    /// The terminal's background was changed and not yet given back (an
    /// invalidate clears `term_bg` to resend it, never this).
    term_bg_owed: bool,
}

/// When the picture last moved (a drag, the wheel), when changed pictures
/// were last held back, and whether a spin is on: render at lower
/// resolution meanwhile.
struct Motion {
    moved: Option<Instant>,
    held: Option<Instant>,
    spin: bool,
}

static MOTION: Mutex<Motion> = Mutex::new(Motion {
    moved: None,
    held: None,
    spin: false,
});

const MOVING: Duration = Duration::from_millis(300);

fn motion() -> std::sync::MutexGuard<'static, Motion> {
    MOTION.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn note_motion_at(t: Instant) {
    motion().moved = Some(t);
}

/// The camera moved: lower resolution for a moment.
pub fn note_motion() {
    note_motion_at(Instant::now());
}

pub fn note_held_at(t: Instant) {
    motion().held = Some(t);
}

pub fn set_spinning(on: bool) {
    motion().spin = on;
}

/// The resolution scale for moving pictures (3D) at `t`.
pub fn lod_at(t: Instant) -> f32 {
    let m = motion();
    let recent = |e: Option<Instant>| e.is_some_and(|e| t >= e && t.duration_since(e) < MOVING);
    if m.spin || recent(m.moved) || recent(m.held) {
        0.5
    } else {
        1.0
    }
}

/// [`lod_at`] now; 1 without images.
pub fn lod() -> f32 {
    if kitty() {
        lod_at(Instant::now())
    } else {
        1.0
    }
}

/// Writes smaller than this are not used to measure the link.
const MEASURABLE: usize = 32 * 1024;
/// A changed picture waits this long at most for the byte budget.
const MAX_HOLD: Duration = Duration::from_millis(500);

/// How long the next changed picture waits after `bytes` went out at
/// `rate` bytes a second.
fn hold_for(bytes: usize, rate: f64) -> Duration {
    Duration::from_secs_f64((bytes as f64 / rate.max(1.0)).min(MAX_HOLD.as_secs_f64()))
}

/// A write that took longer than this means the link is the limit.
const BUSY: Duration = Duration::from_millis(8);

/// A write of `bytes` took `took`: a slow one sets the allowed rate to 80%
/// of what it carried; each fast one gives back a quarter, up to the cap.
pub fn note_write(bytes: usize, took: Duration) {
    let mut s = state();
    // A small write caught behind a hiccup says nothing about the link.
    if took > BUSY && bytes < MEASURABLE {
        return;
    }
    if took > BUSY {
        let carried = bytes as f64 / took.as_secs_f64();
        s.link = Some((carried * 0.8).min(s.cap).max(16.0 * 1024.0));
    } else if let Some(l) = s.link {
        let up = l * 1.25;
        s.link = (up < s.cap).then_some(up);
    }
    s.rate = s.link.unwrap_or(s.cap);
}

/// Bytes a second pictures may use now.
pub fn rate() -> f64 {
    state().rate
}

fn note_encoded(s: &mut State, enc: kitty::Enc, bytes: usize) {
    let i = enc as usize;
    s.sent[i].0 += 1;
    s.sent[i].1 += bytes;
}

/// (images, bytes) sent per encoding (RGBA, RGB, PNG) since the start.
pub fn sent() -> [(usize, usize); 3] {
    state().sent
}

struct KeyReq {
    key: u64,
    version: u64,
    spot: Spot,
    /// Drawn: this version is not on the terminal yet.
    pm: Option<Pixmap>,
}

struct KeyShown {
    id: u32,
    version: u64,
    spot: Spot,
    pm: Pixmap,
}

/// An image at its place on the screen, in pixels (screenshots).
pub struct Placed {
    pub x: u32,
    pub y: u32,
    /// The size it is shown at (it is scaled to this).
    pub w: u32,
    pub h: u32,
    pub pm: Pixmap,
}

/// The default image budget, KiB a second.
pub const DEFAULT_KBPS: f64 = 8192.0;

static STATE: Mutex<State> = Mutex::new(State {
    mode: Mode::Text,
    cell: (10, 20),
    frame: Vec::new(),
    frame_ver: Vec::new(),
    prev: Vec::new(),
    shown: Vec::new(),
    next_id: kitty::FIRST_ID,
    reset: false,
    rate: DEFAULT_KBPS * 1024.0,
    next_ok: None,
    keyed_frame: Vec::new(),
    keyed_shown: Vec::new(),
    cap: DEFAULT_KBPS * 1024.0,
    link: None,
    sent: [(0, 0); 3],
    term_bg: None,
    term_bg_owed: false,
});

/// Cap image traffic at `kib_per_s` (`PLOT_TUI_IMAGE_KBPS`).
pub fn set_rate(kib_per_s: f64) {
    if kib_per_s.is_finite() && kib_per_s > 0.0 {
        let mut s = state();
        s.cap = kib_per_s * 1024.0;
        s.link = None;
        s.rate = s.cap;
    }
}

/// Write `buf` and time it for the pacing.
fn send_timed(out: &mut impl Write, buf: &[u8]) -> io::Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    let t = Instant::now();
    out.write_all(buf)?;
    out.flush()?;
    note_write(buf.len(), t.elapsed());
    Ok(())
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Choose how plots are shown, and a cell's size in pixels when known.
pub fn set_mode(mode: Mode, cell: Option<(u32, u32)>) {
    #[cfg(any(test, feature = "testing"))]
    TEST_MODE.with(|m| m.set(Some(mode)));
    let mut s = state();
    s.mode = mode;
    if let Some(c) = cell.filter(|c| c.0 >= 4 && c.1 >= 8 && c.0 <= 200 && c.1 <= 400) {
        s.cell = c;
    }
    s.reset = true;
}

pub fn mode() -> Mode {
    #[cfg(any(test, feature = "testing"))]
    return TEST_MODE.with(|m| m.get()).unwrap_or(Mode::Text);
    #[cfg(not(any(test, feature = "testing")))]
    state().mode
}

// Tests run in parallel: each test thread has its own mode, text unless
// it sets one.
#[cfg(any(test, feature = "testing"))]
thread_local! {
    static TEST_MODE: std::cell::Cell<Option<Mode>> = const { std::cell::Cell::new(None) };
}

/// What a worker thread needs from the thread that started it. Outside
/// tests the mode and the terminal's abilities are global, and this is
/// empty; tests keep them per thread, so workers take the caller's.
#[derive(Clone, Default)]
pub(crate) struct Ctx {
    #[cfg(any(test, feature = "testing"))]
    mode: Option<Mode>,
    #[cfg(any(test, feature = "testing"))]
    caps: Option<tier::Caps>,
    #[cfg(any(test, feature = "testing"))]
    threads: Option<usize>,
}

impl Ctx {
    pub(crate) fn here() -> Ctx {
        Ctx {
            #[cfg(any(test, feature = "testing"))]
            mode: TEST_MODE.with(|m| m.get()),
            #[cfg(any(test, feature = "testing"))]
            caps: TEST_CAPS.with(|t| t.borrow().clone()),
            #[cfg(any(test, feature = "testing"))]
            threads: par::TEST_THREADS.with(|n| n.get()),
        }
    }

    pub(crate) fn enter(&self) {
        #[cfg(any(test, feature = "testing"))]
        {
            TEST_MODE.with(|m| m.set(self.mode));
            TEST_CAPS.with(|t| *t.borrow_mut() = self.caps.clone());
            par::TEST_THREADS.with(|n| n.set(self.threads));
        }
    }
}

static CAPS: Mutex<Option<tier::Caps>> = Mutex::new(None);
static POINTER_PX: Mutex<Option<(u32, u32)>> = Mutex::new(None);

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static TEST_CAPS: std::cell::RefCell<Option<tier::Caps>> = const { std::cell::RefCell::new(None) };
}

/// What the terminal can do (decided at startup by the probe).
pub fn set_caps(c: tier::Caps) {
    #[cfg(any(test, feature = "testing"))]
    TEST_CAPS.with(|t| *t.borrow_mut() = Some(c.clone()));
    *CAPS.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
}

pub fn caps() -> tier::Caps {
    #[cfg(any(test, feature = "testing"))]
    return TEST_CAPS
        .with(|t| t.borrow().clone())
        .unwrap_or_else(|| tier::Caps {
            images: kitty(),
            ..tier::Caps::default()
        });
    #[cfg(not(any(test, feature = "testing")))]
    CAPS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| tier::Caps {
            images: kitty(),
            ..tier::Caps::default()
        })
}

/// The pointer's last position in pixels (pixel mouse reports only).
pub fn set_pointer_px(p: Option<(u32, u32)>) {
    *POINTER_PX.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

pub fn pointer_px() -> Option<(u32, u32)> {
    *POINTER_PX.lock().unwrap_or_else(|e| e.into_inner())
}

/// Images are on.
pub fn kitty() -> bool {
    mode() == Mode::Kitty
}

pub fn cell_px() -> (u32, u32) {
    state().cell
}

/// A cell's new size (the font changed); everything is sent again.
pub fn set_cell_px(cell: (u32, u32)) {
    let mut s = state();
    if cell != s.cell && cell.0 >= 4 && cell.1 >= 8 {
        s.cell = cell;
    }
    s.reset = true;
}

/// The pixel size of a cell rectangle on the terminal.
pub fn px_of(r: Rect) -> (u32, u32) {
    let (cw, ch) = cell_px();
    (u32::from(r.width) * cw, u32::from(r.height) * ch)
}

/// The canvas a view draws for `r`: the cells' pixels with images, two
/// pixels per cell (half blocks) without.
pub fn canvas_px(r: Rect) -> (u32, u32) {
    if kitty() {
        px_of(r)
    } else {
        (u32::from(r.width), u32::from(r.height) * 2)
    }
}

/// How many min/max buckets a line chart `cols` wide needs: one per pixel
/// with images, two per cell for braille.
pub fn buckets(cols: u16) -> usize {
    if kitty() {
        (usize::from(cols) * cell_px().0 as usize).max(2)
    } else {
        (usize::from(cols) * 2).max(2)
    }
}

/// Pixel scale of strokes and text: 1 for a 20-pixel-high cell.
pub fn scale() -> f32 {
    (cell_px().1 as f32 / 20.0).clamp(0.5, 4.0)
}

/// Start a frame: no images yet.
pub fn begin_frame() {
    // Only a 3D view drawn this frame spins (it says so as it draws).
    set_spinning(false);
    let mut s = state();
    let frame = std::mem::take(&mut s.frame);
    let ver = std::mem::take(&mut s.frame_ver);
    s.prev = frame
        .into_iter()
        .zip(ver)
        .filter_map(|((r, pm), v)| match v {
            (Some(v), Some(h)) => Some((r, v, h, pm)),
            _ => None,
        })
        .collect();
    s.keyed_frame.clear();
}

/// Show image `key` at `at` this frame. When this `version` of it is
/// already on the terminal it is only moved (if `at` changed); otherwise
/// `make` draws it and it is sent. Keys not shown in a frame are deleted.
/// Images on only.
pub fn keyed(key: u64, version: u64, at: Spot, make: impl FnOnce() -> Option<Pixmap>) {
    if at.crop.2 == 0 || at.crop.3 == 0 {
        return;
    }
    let have = {
        let s = state();
        !s.reset
            && s.keyed_shown
                .iter()
                .any(|(k, o)| *k == key && o.version == version)
    };
    let pm = if have {
        None
    } else {
        #[cfg(any(test, feature = "testing"))]
        KEYED_MADE.with(|m| m.borrow_mut().push(at.under));
        match make() {
            Some(p) => Some(p),
            None => return,
        }
    };
    state().keyed_frame.push(KeyReq {
        key,
        version,
        spot: at,
        pm,
    });
}

/// Queue `pm` over the cells of `r` for this frame (images on).
pub fn place(r: Rect, pm: Pixmap) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    #[cfg(any(test, feature = "testing"))]
    MADE.with(|m| m.set(m.get() + 1));
    let mut s = state();
    s.frame.push((r, pm));
    s.frame_ver.push((None, None));
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    /// Whole-cell pictures this test thread handed over freshly drawn.
    static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    /// Keyed pictures this test thread made, by whether each lies under.
    static KEYED_MADE: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The keyed pictures made since the last call, each `under` or not
/// (tests).
#[cfg(any(test, feature = "testing"))]
pub fn keyed_made() -> Vec<bool> {
    KEYED_MADE.with(|m| std::mem::take(&mut *m.borrow_mut()))
}

/// How many whole-cell pictures this thread has drawn anew (tests).
#[cfg(any(test, feature = "testing"))]
pub fn made() -> usize {
    MADE.with(|m| m.get())
}

/// [`place`] a picture of `r` that is `version`: when the last frame
/// showed this version at `r`, that picture (and its hash) is used again
/// and `make` is not called (#42). The version must cover everything the
/// picture shows.
pub fn place_versioned(r: Rect, version: u64, make: impl FnOnce() -> Option<Pixmap>) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let mut s = state();
    if let Some(i) = s.prev.iter().position(|p| p.0 == r && p.1 == version) {
        let (_, v, h, pm) = s.prev.swap_remove(i);
        s.frame.push((r, pm));
        s.frame_ver.push((Some(v), Some(h)));
        return;
    }
    drop(s);
    let Some(pm) = make() else { return };
    #[cfg(any(test, feature = "testing"))]
    MADE.with(|m| m.set(m.get() + 1));
    let mut s = state();
    s.frame.push((r, pm));
    s.frame_ver.push((Some(version), None));
}

/// Show a canvas drawn at [`canvas_px`] of `r`: as an image, or as half
/// blocks in the cells.
pub fn show(f: &mut Frame, r: Rect, c: Canvas) {
    if kitty() {
        place(r, c.pm);
        // The image sits under cell backgrounds (kitty::Z), so the covered
        // cells go back to the terminal's default; what is drawn over them
        // after this (a box) still covers the picture. From bpm-hub-tui
        // (b82da3e), whose pages paint a background on every cell.
        let buf = f.buffer_mut();
        let cells = r.intersection(buf.area);
        for y in cells.y..cells.y + cells.height {
            for x in cells.x..cells.x + cells.width {
                buf[(x, y)].set_bg(Color::Reset);
            }
        }
    } else {
        halfblocks(f.buffer_mut(), r, &c.pm);
    }
}

/// The images of the frame drawn last (screenshots).
pub fn frame_images() -> Vec<(Rect, Pixmap)> {
    state().frame.clone()
}

/// The cells every image of this frame covers (whole-cell pictures and
/// keyed strips). Kitty draws plot-tui's images under every cell with a
/// background of its own, so these cells must stay on the terminal's
/// default for the pictures to show.
pub fn image_cells() -> Vec<Rect> {
    if !kitty() {
        return Vec::new();
    }
    let s = state();
    let (cw, ch) = (s.cell.0.max(1), s.cell.1.max(1));
    let mut out: Vec<Rect> = s.frame.iter().map(|(r, _)| *r).collect();
    for k in &s.keyed_frame {
        let sp = &k.spot;
        let w = (sp.off.0 + sp.crop.2).div_ceil(cw);
        let h = (sp.off.1 + sp.crop.3).div_ceil(ch);
        out.push(Rect::new(sp.cell.0, sp.cell.1, w as u16, h as u16));
    }
    out
}

/// The part of `pm` in `crop`.
fn cropped(pm: &Pixmap, crop: (u32, u32, u32, u32)) -> Option<Pixmap> {
    let mut out = Pixmap::new(crop.2.max(1), crop.3.max(1))?;
    out.draw_pixmap(
        -(crop.0 as i32),
        -(crop.1 as i32),
        pm.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        tiny_skia::Transform::identity(),
        None,
    );
    Some(out)
}

static WRITES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Bytes for the terminal that go after the next frame (an OSC 52
/// clipboard write, say): the binary writes [`take_writes`] after the
/// frame. From the hubs' tui-gfx.
pub fn queue_write(s: String) {
    WRITES.lock().unwrap_or_else(|e| e.into_inner()).push(s);
}

/// Everything queued by [`queue_write`], oldest first, once.
pub fn take_writes() -> Vec<String> {
    std::mem::take(&mut *WRITES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The terminal's background as half blocks see it, when it did not say.
pub const BACKDROP: (u8, u8, u8) = (0x12, 0x14, 0x18);

/// The screen in `buf` with this frame's images, as PNG bytes, on the
/// terminal's background (OSC 11) or [`BACKDROP`], text with no colour of
/// its own in `fg`. Empty if the screen has no area.
pub fn shot_png(buf: &ratatui::buffer::Buffer, fg: ratatui::style::Color) -> Vec<u8> {
    if buf.area.is_empty() {
        return Vec::new();
    }
    let bg = caps().bg.unwrap_or(BACKDROP);
    shot::compose_on(buf, &frame_placed(), cell_px(), bg, fg)
        .map(|pm| shot::png_bytes(&pm))
        .unwrap_or_default()
}

/// Every image of the frame (this one while drawing, else the last), in
/// pixels, strips under the rest: what a screenshot composes.
pub fn frame_placed() -> Vec<Placed> {
    let s = state();
    let (cw, ch) = s.cell;
    let mut out = Vec::new();
    let mut strip = |spot: &Spot, pm: &Pixmap| {
        if let Some(c) = cropped(pm, spot.crop) {
            out.push(Placed {
                x: u32::from(spot.cell.0) * cw + spot.off.0,
                y: u32::from(spot.cell.1) * ch + spot.off.1,
                w: c.width(),
                h: c.height(),
                pm: c,
            });
        }
    };
    if s.keyed_frame.is_empty() {
        for (_, o) in &s.keyed_shown {
            strip(&o.spot, &o.pm);
        }
    } else {
        for r in &s.keyed_frame {
            let pm = r.pm.as_ref().or_else(|| {
                s.keyed_shown
                    .iter()
                    .find(|(k, _)| *k == r.key)
                    .map(|(_, o)| &o.pm)
            });
            if let Some(pm) = pm {
                strip(&r.spot, pm);
            }
        }
    }
    for (r, pm) in &s.frame {
        out.push(Placed {
            x: u32::from(r.x) * cw,
            y: u32::from(r.y) * ch,
            w: u32::from(r.width) * cw,
            h: u32::from(r.height) * ch,
            pm: pm.clone(),
        });
    }
    out
}

/// Send everything again at the next flush.
pub fn invalidate() {
    let mut s = state();
    s.reset = true;
    s.term_bg = None;
}

/// Give the terminal its own background back (OSC 111) if plot-tui set
/// one; at exit, and from the panic hook.
pub fn restore_bg(out: &mut impl Write) -> io::Result<()> {
    let owed = {
        let mut s = state();
        s.term_bg = None;
        std::mem::take(&mut s.term_bg_owed)
    };
    if owed {
        out.write_all(b"\x1b]111\x1b\\")?;
        out.flush()?;
    }
    Ok(())
}

/// With pictures on, tell the terminal the theme's background (OSC 11)
/// when it changes: the images sit under the cells, so whatever a picture
/// leaves see-through shows the terminal's background, not the painted one.
fn set_term_bg(s: &mut State, out: &mut impl Write) -> io::Result<()> {
    let want = paint::rgb_of(tui_theme::bg());
    if s.term_bg != Some(want) {
        write!(
            out,
            "\x1b]11;rgb:{:02x}/{:02x}/{:02x}\x1b\\",
            want.0, want.1, want.2
        )?;
        s.term_bg = Some(want);
        s.term_bg_owed = true;
    }
    Ok(())
}

/// Put this frame's images on the terminal: send the ones that changed,
/// delete the ones that are gone. True when changed pictures were held
/// back for the byte budget: draw again later.
pub fn flush(out: &mut impl Write) -> io::Result<bool> {
    let kitty = kitty();
    let mut s = state();
    if !kitty {
        return Ok(false);
    }
    set_term_bg(&mut s, out)?;
    let mut buf: Vec<u8> = Vec::new();
    if s.reset {
        kitty::delete_all(&mut buf)?;
        s.shown.clear();
        s.keyed_shown.clear();
        s.reset = false;
    }
    let reqs = std::mem::take(&mut s.keyed_frame);
    let frame = std::mem::take(&mut s.frame);
    let mut ver = std::mem::take(&mut s.frame_ver);
    ver.resize(frame.len(), (None, None));
    let n = par::threads();
    let hashes = {
        let _t = prof::span("hash");
        // A picture used again from the last frame has its hash (#42);
        // the threads start only for those that have none.
        let todo: Vec<usize> = (0..frame.len()).filter(|&k| ver[k].1.is_none()).collect();
        let fresh = if todo.is_empty() {
            Vec::new()
        } else {
            par::map_n(n, todo.len(), |j| {
                hash_of(frame[todo[j]].0, &frame[todo[j]].1)
            })
        };
        let mut fresh = fresh.into_iter();
        (0..frame.len())
            .map(|k| ver[k].1.unwrap_or_else(|| fresh.next().unwrap_or_default()))
            .collect::<Vec<u64>>()
    };
    for (v, h) in ver.iter_mut().zip(&hashes) {
        v.1 = Some(*h);
    }
    // Same layout, only contents changed, and over budget: hold them.
    let now = Instant::now();
    let same_layout =
        frame.len() == s.shown.len() && frame.iter().zip(&s.shown).all(|((r, _), o)| *r == o.rect);
    let changed = hashes.iter().zip(&s.shown).any(|(h, o)| o.hash != *h);
    let hold = same_layout && changed && s.next_ok.is_some_and(|t| now < t);
    let send: Vec<usize> = if hold {
        Vec::new()
    } else {
        (0..frame.len())
            .filter(|&k| {
                !s.shown
                    .get(k)
                    .is_some_and(|o| o.hash == hashes[k] && o.rect == frame[k].0)
            })
            .collect()
    };
    // Every picture that goes out is packed first, on the worker threads:
    // several pictures side by side, one big picture in pieces.
    let mut packed = {
        let _t = prof::span("pack");
        let jobs: Vec<&Pixmap> = reqs
            .iter()
            .filter_map(|r| r.pm.as_ref())
            .chain(send.iter().map(|&k| &frame[k].1))
            .collect();
        let inner = (n / jobs.len().max(1)).max(1);
        if jobs.is_empty() {
            Vec::new().into_iter()
        } else {
            par::map_n(n, jobs.len(), |j| kitty::pack(jobs[j], inner)).into_iter()
        }
    };
    // Keyed images first, and never held: a strip that only moves costs a
    // placement, and the axes in the cells move with it.
    let mut old = std::mem::take(&mut s.keyed_shown);
    let mut now_shown = Vec::with_capacity(reqs.len());
    let mut deletes = Vec::new();
    for r in reqs {
        let prev = old
            .iter()
            .position(|(k, _)| *k == r.key)
            .map(|i| old.swap_remove(i).1);
        match (r.pm, prev) {
            (Some(pm), prev) => {
                let Some(p) = packed.next() else { continue };
                let id = s.next_id;
                s.next_id = s.next_id.checked_add(1).unwrap_or(kitty::FIRST_ID);
                let n = kitty::transmit_at_packed(&mut buf, id, &r.spot, &p)?;
                note_encoded(&mut s, p.enc, n);
                deletes.extend(prev.map(|p| p.id));
                now_shown.push((
                    r.key,
                    KeyShown {
                        id,
                        version: r.version,
                        spot: r.spot,
                        pm,
                    },
                ));
            }
            (None, Some(p)) => {
                if p.spot != r.spot {
                    kitty::place(&mut buf, p.id, &r.spot)?;
                }
                now_shown.push((r.key, KeyShown { spot: r.spot, ..p }));
            }
            // Gone between drawing and sending (a reset): drawn next frame.
            (None, None) => {}
        }
    }
    deletes.extend(old.into_iter().map(|(_, o)| o.id));
    for id in deletes {
        kitty::delete(&mut buf, id)?;
    }
    s.keyed_shown = now_shown;
    if hold {
        s.frame = frame;
        s.frame_ver = ver;
        drop(s);
        note_held_at(now);
        send_timed(out, &buf)?;
        return Ok(true);
    }
    for k in send {
        let Some(p) = packed.next() else { break };
        let rect = frame[k].0;
        let id = s.next_id;
        s.next_id = s.next_id.checked_add(1).unwrap_or(kitty::FIRST_ID);
        let n = kitty::transmit_packed(&mut buf, id, rect, &p)?;
        note_encoded(&mut s, p.enc, n);
        let new = kitty::Shown {
            id,
            hash: hashes[k],
            rect,
        };
        if k < s.shown.len() {
            let old = std::mem::replace(&mut s.shown[k], new);
            kitty::delete(&mut buf, old.id)?;
        } else {
            s.shown.push(new);
        }
    }
    let keep = frame.len().min(s.shown.len());
    let gone: Vec<kitty::Shown> = s.shown.drain(keep..).collect();
    for o in gone {
        kitty::delete(&mut buf, o.id)?;
    }
    s.frame = frame;
    s.frame_ver = ver;
    if !buf.is_empty() {
        s.next_ok = Some(now + hold_for(buf.len(), s.rate));
    }
    drop(s);
    send_timed(out, &buf)?;
    Ok(false)
}

/// Remove every image (leaving the program).
pub fn clear_all(out: &mut impl Write) -> io::Result<()> {
    if mode() == Mode::Kitty {
        kitty::delete_all(out)?;
        out.flush()?;
    }
    let mut s = state();
    s.shown.clear();
    s.frame.clear();
    s.frame_ver.clear();
    s.prev.clear();
    s.keyed_shown.clear();
    s.keyed_frame.clear();
    Ok(())
}

fn hash_of(r: Rect, pm: &Pixmap) -> u64 {
    let mut h = DefaultHasher::new();
    (r.x, r.y, r.width, r.height, pm.width(), pm.height()).hash(&mut h);
    pm.data().hash(&mut h);
    h.finish()
}

/// A pixel as a cell color, blended onto the theme's background, or `None`
/// when it is (nearly) transparent.
fn cell_color(pm: &Pixmap, x: u32, y: u32) -> Option<Color> {
    let p = pm.pixel(x, y)?;
    let a = p.alpha();
    if a < 24 {
        return None;
    }
    // Premultiplied: add the theme's background under what is not covered.
    let backdrop = paint::rgb_of(tui_theme::bg());
    let k = 255 - u16::from(a);
    let mix = |v: u8, b: u8| (u16::from(v) + u16::from(b) * k / 255).min(255) as u8;
    Some(Color::Rgb(
        mix(p.red(), backdrop.0),
        mix(p.green(), backdrop.1),
        mix(p.blue(), backdrop.2),
    ))
}

/// Draw `pm` (two pixel rows per cell row) into the cells of `r` as half
/// blocks; transparent halves keep the terminal's background.
pub fn halfblocks(buf: &mut Buffer, r: Rect, pm: &Pixmap) {
    let r = r.intersection(buf.area);
    for cy in 0..r.height {
        for cx in 0..r.width {
            let (px, py) = (u32::from(cx), u32::from(cy) * 2);
            let top = cell_color(pm, px, py);
            let bot = cell_color(pm, px, py + 1);
            let cell = &mut buf[(r.x + cx, r.y + cy)];
            match (top, bot) {
                (None, None) => {}
                (Some(t), Some(b)) => {
                    cell.set_symbol("▀").set_fg(t).set_bg(b);
                }
                (Some(t), None) => {
                    cell.set_symbol("▀").set_fg(t).set_bg(Color::Reset);
                }
                (None, Some(b)) => {
                    cell.set_symbol("▄").set_fg(b).set_bg(Color::Reset);
                }
            }
        }
    }
}

/// Tests run one at a time through this when they change the mode.
#[cfg(any(test, feature = "testing"))]
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, r: u8) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(r, 0, 0, 255));
        pm
    }

    fn spot(x: u16, off: u32) -> Spot {
        Spot {
            cell: (x, 2),
            off: (off, 3),
            crop: (0, 0, 30, 40),
            under: false,
            over: false,
        }
    }

    fn frame(f: impl FnOnce()) -> String {
        begin_frame();
        f();
        let mut out = Vec::new();
        flush(&mut out).unwrap();
        String::from_utf8_lossy(&out).to_string()
    }

    #[test]
    fn a_picture_of_a_version_already_shown_is_not_made_again() {
        // Issue #42: whole-cell pictures were drawn and hashed every
        // frame, changed or not (the Waveform view under the mouse).
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        invalidate();
        let r = Rect::new(2, 2, 3, 2);
        let made = std::cell::Cell::new(0);
        let show = |v: u64, r: Rect, red: u8| {
            frame(|| {
                place_versioned(r, v, || {
                    made.set(made.get() + 1);
                    Some(solid(30, 40, red))
                })
            })
        };
        assert!(show(1, r, 10).contains("a=T"), "the first time it goes");
        assert_eq!(made.get(), 1);
        assert!(!show(1, r, 10).contains("a=T"), "the same: nothing sent");
        assert_eq!(made.get(), 1, "and not made again");
        assert!(show(2, r, 20).contains("a=T"), "a new version goes");
        assert_eq!(made.get(), 2);
        show(2, Rect::new(3, 2, 3, 2), 20);
        assert_eq!(made.get(), 3, "moved: made again");
        // A plain picture in between does not lose the versioned one.
        frame(|| {
            place(r, solid(30, 40, 30));
            place_versioned(Rect::new(3, 2, 3, 2), 2, || {
                made.set(made.get() + 1);
                Some(solid(30, 40, 20))
            });
        });
        assert_eq!(made.get(), 3);
        set_mode(Mode::Text, None);
    }

    /// What hashing and each encoding cost on a 3D-sized picture (release:
    /// `./tools/cargo.sh test --release -p plot-views encode_costs -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn encode_costs() {
        let (w, h) = (1080, 880);
        let mut pm = Pixmap::new(w, h).unwrap();
        // A shaded surface: smooth gradients with edges, like 3D.
        for (i, p) in pm.data_mut().chunks_mut(4).enumerate() {
            let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
            let v = ((x * 0.02).sin() * (y * 0.015).cos() * 0.5 + 0.5) * 255.0;
            let facet = ((x / 18.0).floor() + (y / 14.0).floor()) as u8 % 7;
            p.copy_from_slice(&[v as u8, (v * 0.6) as u8 + facet, 255 - v as u8, 255]);
        }
        let t = Instant::now();
        let hsh = hash_of(Rect::new(0, 0, 108, 44), &pm);
        println!("hash {:.1} ms ({hsh:x})", t.elapsed().as_secs_f64() * 1e3);
        for level in [1, 3, 6] {
            let t = Instant::now();
            let n = kitty::encode_level(&pm, kitty::Enc::ZlibRgb, level).0.len();
            println!(
                "zlib {level} RGB {:.1} ms {} KiB",
                t.elapsed().as_secs_f64() * 1e3,
                n / 1024
            );
        }
        let t = Instant::now();
        let n = kitty::encode(&pm, kitty::Enc::Png).0.len();
        println!(
            "png {:.1} ms {} KiB",
            t.elapsed().as_secs_f64() * 1e3,
            n / 1024
        );
    }

    #[test]
    fn writes_come_back_once_in_order() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take_writes();
        queue_write("a".into());
        queue_write("b".into());
        assert_eq!(take_writes(), vec!["a".to_string(), "b".to_string()]);
        assert!(take_writes().is_empty());
    }

    #[test]
    fn a_screenshot_is_the_screen_on_the_terminals_background() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Text, None);
        let empty = Buffer::empty(Rect::new(0, 0, 0, 0));
        assert!(
            shot_png(&empty, Color::White).is_empty(),
            "no area, no picture"
        );
        let buf = Buffer::empty(Rect::new(0, 0, 4, 2));
        let png = shot_png(&buf, Color::White);
        assert_eq!(&png[1..4], b"PNG");
        // Unknown terminal background: the backdrop.
        let pm = tiny_skia::Pixmap::decode_png(&png).unwrap();
        let p = pm.pixel(0, 0).unwrap();
        assert_eq!((p.red(), p.green(), p.blue()), BACKDROP);
    }

    #[test]
    fn show_in_kitty_mode_clears_the_covered_backgrounds() {
        // The image sits under cell backgrounds (kitty::Z): a background left
        // on its cells would hide it (bpm-hub-tui paints its page on every
        // cell; b82da3e). Cells outside keep theirs.
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        invalidate();
        let page = Color::Rgb(14, 16, 20);
        let r = Rect::new(2, 1, 5, 3);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(10, 6)).unwrap();
        begin_frame();
        term.draw(|f| {
            let a = f.area();
            f.buffer_mut()
                .set_style(a, ratatui::style::Style::default().bg(page));
            let (w, h) = canvas_px(r);
            show(f, r, Canvas::new(w, h).unwrap());
        })
        .unwrap();
        set_mode(Mode::Text, None);
        let buf = term.backend().buffer();
        for y in 0..6 {
            for x in 0..10 {
                let inside = r.contains(ratatui::layout::Position { x, y });
                let want = if inside { Color::Reset } else { page };
                assert_eq!(buf[(x, y)].bg, want, "({x},{y})");
            }
        }
    }

    #[test]
    fn opaque_images_send_rgb_or_png() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        set_caps(tier::Caps {
            images: true,
            bg: Some((16, 18, 22)),
            ..tier::Caps::default()
        });
        invalidate();
        let out = frame(|| place(Rect::new(0, 0, 3, 2), solid(30, 40, 90)));
        assert!(
            out.contains("f=24,") || out.contains("f=100,"),
            "{out:.100}"
        );
        // With a hole in it, alpha is kept.
        let mut holed = solid(30, 40, 91);
        holed.pixels_mut()[5] = tiny_skia::PremultipliedColorU8::TRANSPARENT;
        let out = frame(|| place(Rect::new(0, 0, 3, 2), holed));
        assert!(out.contains("f=32,"), "{out:.100}");
        // A canvas is opaque in the theme's background (not the
        // terminal's), whether or not the terminal said what its is.
        let c = Canvas::opaque(4, 4).unwrap();
        assert!(c.pm.pixels().iter().all(|p| p.alpha() == 255));
        assert_eq!(
            c.pm.pixel(1, 1).unwrap().green(),
            0x0D,
            "Param Page's near black"
        );
        set_caps(tier::Caps {
            images: true,
            bg: None,
            ..tier::Caps::default()
        });
        tui_theme::set(tui_theme::Theme::Light);
        let p = Canvas::opaque(4, 4).unwrap().pm.pixel(1, 1).unwrap();
        assert_eq!(
            (p.red(), p.green(), p.blue(), p.alpha()),
            (0xE3, 0xE4, 0xE0, 255),
            "Light's paper"
        );
        tui_theme::set(tui_theme::Theme::ParamPage);
        set_caps(tier::Caps::default());
        assert_eq!(
            Canvas::opaque(4, 4)
                .unwrap()
                .pm
                .pixel(1, 1)
                .unwrap()
                .alpha(),
            0
        );
    }

    #[test]
    fn lod_halves_while_moving() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let t = Instant::now() + Duration::from_secs(100);
        assert_eq!(lod_at(t), 1.0);
        note_motion_at(t);
        assert_eq!(lod_at(t + Duration::from_millis(100)), 0.5);
        assert_eq!(lod_at(t + Duration::from_millis(400)), 1.0);
        set_spinning(true);
        assert_eq!(lod_at(t + Duration::from_secs(9)), 0.5);
        set_spinning(false);
        // Pictures held back for the link: lower too.
        note_held_at(t + Duration::from_secs(20));
        assert_eq!(lod_at(t + Duration::from_millis(20_100)), 0.5);
        assert_eq!(lod_at(t + Duration::from_secs(21)), 1.0);
    }

    #[test]
    fn a_small_stalled_write_does_not_set_the_rate() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_rate(8192.0);
        // A few hundred bytes of placements caught behind a hiccup say
        // nothing about what the link carries.
        note_write(400, Duration::from_millis(9));
        assert_eq!(rate(), 8192.0 * 1024.0);
        // And however slow the link, a picture waits half a second at most.
        assert!(hold_for(4_000_000, 64.0 * 1024.0) <= Duration::from_millis(500));
        assert_eq!(hold_for(1024, 1_024_000.0), Duration::from_millis(1));
    }

    #[test]
    fn a_slow_write_lowers_the_rate() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_rate(8192.0);
        assert_eq!(rate(), 8192.0 * 1024.0);
        note_write(4096, Duration::from_millis(1));
        assert_eq!(rate(), 8192.0 * 1024.0, "a fast write changes nothing");
        // 200 kB in 100 ms: the link does 2 MB/s, so 1.6 MB/s is allowed.
        note_write(200_000, Duration::from_millis(100));
        assert!((rate() - 1.6e6).abs() < 1e3, "{}", rate());
        // Fast writes give it back, a step at a time, up to the cap.
        note_write(4096, Duration::from_millis(1));
        let r = rate();
        assert!(r > 1.6e6 && r < 8192.0 * 1024.0, "{r}");
        for _ in 0..40 {
            note_write(4096, Duration::from_millis(1));
        }
        assert_eq!(rate(), 8192.0 * 1024.0);
        set_rate(DEFAULT_KBPS);
    }

    #[test]
    fn same_key_and_version_is_only_moved() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        let made = std::cell::Cell::new(0);
        let mk = || {
            made.set(made.get() + 1);
            Some(solid(30, 40, 200))
        };
        let a = frame(|| keyed(7, 1, spot(4, 0), mk));
        assert!(a.contains("a=T"), "{a:.120}");
        assert!(a.contains("\x1b[3;5H"), "placed at its cell: {a:.120}");
        let b = frame(|| keyed(7, 1, spot(3, 6), mk));
        assert_eq!(made.get(), 1, "not drawn again");
        assert!(!b.contains("a=T"), "{b}");
        assert!(b.contains("a=p,") && b.contains("X=6,Y=3"), "{b}");
        // Not moved: nothing at all.
        assert!(frame(|| keyed(7, 1, spot(3, 6), mk)).is_empty());
        // The screenshot sees it at its pixels.
        let placed = frame_placed();
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].x, placed[0].y), (36, 43));
        // A new version is sent and the old one deleted after.
        let c = frame(|| keyed(7, 2, spot(3, 6), mk));
        assert!(c.contains("a=T") && c.contains("a=d,d=I"), "{c:.200}");
        assert!(c.find("a=T") < c.find("a=d,d=I"));
        assert_eq!(made.get(), 2);
    }

    #[test]
    fn unused_keys_are_deleted() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        frame(|| {
            keyed(1, 1, spot(1, 0), || Some(solid(30, 40, 1)));
            keyed(2, 1, spot(5, 0), || Some(solid(30, 40, 2)));
        });
        let out = frame(|| keyed(2, 1, spot(5, 0), || Some(solid(30, 40, 2))));
        assert_eq!(out.matches("a=d,d=I").count(), 1, "{out}");
        assert!(!out.contains("a=T"));
    }

    #[test]
    fn resize_drops_every_keyed_image() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        frame(|| keyed(9, 1, spot(1, 0), || Some(solid(30, 40, 9))));
        set_cell_px((12, 24));
        let out = frame(|| keyed(9, 1, spot(1, 0), || Some(solid(30, 40, 9))));
        assert!(out.contains("a=d,d=A"), "everything cleared");
        assert!(out.contains("a=T"), "sent again: {out:.80}");
        set_cell_px((10, 20));
    }

    #[test]
    fn flush_sends_changed_images_and_deletes_gone_ones() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        let mut pm = Pixmap::new(20, 20).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        begin_frame();
        place(Rect::new(1, 1, 2, 1), pm.clone());
        let mut out = Vec::new();
        flush(&mut out).unwrap();
        let s = String::from_utf8_lossy(&out).to_string();
        assert!(s.contains("a=d,d=A"), "the first flush clears");
        // Opaque: RGB.
        assert!(
            s.contains("\x1b[2;2H\x1b_Ga=T,f=24,o=z,s=20,v=20")
                || s.contains("\x1b[2;2H\x1b_Ga=T,f=100,s=20,v=20"),
            "{s:.80}"
        );
        // The same image again sends nothing.
        begin_frame();
        place(Rect::new(1, 1, 2, 1), pm.clone());
        let mut out = Vec::new();
        flush(&mut out).unwrap();
        assert!(out.is_empty());
        // A changed picture inside the budget's wait is held back.
        set_rate(0.001);
        let mut red2 = pm.clone();
        red2.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        begin_frame();
        place(Rect::new(1, 1, 2, 1), red2.clone());
        flush(&mut Vec::new()).unwrap();
        begin_frame();
        place(Rect::new(1, 1, 2, 1), pm.clone());
        let mut out = Vec::new();
        assert!(flush(&mut out).unwrap(), "held");
        assert!(out.is_empty());
        set_rate(DEFAULT_KBPS);
        state().next_ok = None;
        // No image this frame: the old one is deleted.
        begin_frame();
        let mut out = Vec::new();
        flush(&mut out).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("a=d,d=I,i="));
        set_mode(Mode::Text, None);
    }

    #[test]
    fn with_pictures_the_terminal_takes_the_themes_background_until_restored() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Kitty, Some((10, 20)));
        invalidate();
        tui_theme::set(tui_theme::Theme::Light);
        let flushed = || {
            let mut out = Vec::new();
            begin_frame();
            flush(&mut out).unwrap();
            String::from_utf8_lossy(&out).to_string()
        };
        assert!(flushed().contains("\x1b]11;rgb:e3/e4/e0\x1b\\"), "set once");
        assert!(!flushed().contains("]11;"), "not again while it holds");
        tui_theme::set(tui_theme::Theme::HighContrast);
        assert!(
            flushed().contains("\x1b]11;rgb:00/00/00\x1b\\"),
            "a new theme, a new colour"
        );
        let mut out = Vec::new();
        restore_bg(&mut out).unwrap();
        assert_eq!(out, b"\x1b]111\x1b\\", "the terminal's own back");
        let mut again = Vec::new();
        restore_bg(&mut again).unwrap();
        assert!(again.is_empty(), "only once");
        // A resize between the last frame and the quit still restores.
        flushed();
        invalidate();
        let mut out = Vec::new();
        restore_bg(&mut out).unwrap();
        assert_eq!(out, b"\x1b]111\x1b\\", "after an invalidate too");
        tui_theme::set(tui_theme::Theme::ParamPage);
        set_mode(Mode::Text, None);
        let mut text = Vec::new();
        begin_frame();
        flush(&mut text).unwrap();
        assert!(
            text.is_empty(),
            "text mode leaves the terminal's colour alone"
        );
    }

    #[test]
    fn half_blocks_carry_two_pixels_a_cell() {
        let mut pm = Pixmap::new(2, 2).unwrap();
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let red = tiny_skia::PremultipliedColorU8::from_rgba(255, 0, 0, 255).unwrap();
        pm.pixels_mut()[0] = red; // (0, 0): top of cell 0
        pm.pixels_mut()[3] = red; // (1, 1): bottom of cell 1
        let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
        halfblocks(&mut buf, Rect::new(0, 0, 2, 1), &pm);
        assert_eq!(buf[(0, 0)].symbol(), "▀");
        assert_eq!(buf[(1, 0)].symbol(), "▄");
        assert_eq!(buf[(0, 0)].fg, Color::Rgb(255, 0, 0));
    }

    #[test]
    fn a_half_transparent_half_block_mixes_with_the_theme_background() {
        let mut pm = Pixmap::new(1, 2).unwrap();
        pm.fill(tiny_skia::Color::TRANSPARENT);
        // Half-covered black: the rest is whatever is behind.
        pm.pixels_mut()[0] = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, 128).unwrap();
        tui_theme::set(tui_theme::Theme::Light);
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
        halfblocks(&mut buf, Rect::new(0, 0, 1, 1), &pm);
        let Color::Rgb(r, _, _) = buf[(0, 0)].fg else {
            panic!()
        };
        tui_theme::set(tui_theme::Theme::ParamPage);
        assert!(
            (105..=122).contains(&r),
            "half of Light's paper, not of near black: {r}"
        );
    }
}
