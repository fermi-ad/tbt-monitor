//! Helpers for the operations tests: drawing, finding, clicking, a page fed
//! as the IOC would feed it, and a temporary export directory. The page's own
//! `tests.rs` helpers are private to it and stay untouched.

use super::super::state::now_secs;
use super::super::DringDashboard;
use base64::Engine;
use bpm_registry::dring::{bpm_at, bpm_pv, node_pv, orbit_pv, setting_pv, BPM_COUNT, NODES};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use pv_registry::{Handle, PvStatus, PvValue};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::Terminal;

pub fn key(c: KeyCode) -> Event {
    Event::Key(KeyEvent::new(c, KeyModifiers::NONE))
}

pub fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

pub fn draw_buf(d: &mut DringDashboard, w: u16, h: u16) -> Buffer {
    let _g = crate::test_env::drawing();
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| d.render(f, f.area())).unwrap();
    t.backend().buffer().clone()
}

pub fn rows_of(buf: &Buffer) -> Vec<String> {
    let a = buf.area;
    (0..a.height)
        .map(|y| {
            (0..a.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect()
        })
        .collect()
}

pub fn draw(d: &mut DringDashboard, w: u16, h: u16) -> Vec<String> {
    rows_of(&draw_buf(d, w, h))
}

/// Column (cells, one past the match's first) and row of `needle` on row `y`.
pub fn find_in(rows: &[String], y: usize, needle: &str) -> Option<(u16, u16)> {
    let r = &rows[y];
    r.find(needle)
        .map(|b| (r[..b].chars().count() as u16 + 1, y as u16))
}

pub fn click_at(d: &mut DringDashboard, r: &Handle, (x, y): (u16, u16)) {
    d.handle_event(&mouse(MouseEventKind::Down(MouseButton::Left), x, y), r);
    d.handle_event(&mouse(MouseEventKind::Up(MouseButton::Left), x, y), r);
}

/// The text both OSC 52 sequences carry, checking they carry the same.
pub fn clipboard(w: &str) -> String {
    let body = |tag: &str| {
        let start = w.find(tag).unwrap_or_else(|| panic!("{tag} in {w:?}")) + tag.len();
        let end = start + w[start..].find('\x07').unwrap();
        w[start..end].to_string()
    };
    let (c, p) = (body("\x1b]52;c;"), body("\x1b]52;p;"));
    assert_eq!(c, p, "CLIPBOARD and PRIMARY get the same text");
    let bytes = base64::engine::general_purpose::STANDARD.decode(c).unwrap();
    String::from_utf8(bytes).unwrap()
}

pub fn status(rows: &[String]) -> &str {
    &rows[2]
}

/// Row 1's chip at `label`, clicked.
pub fn click_chip(d: &mut DringDashboard, r: &Handle, rows: &[String], label: &str) {
    let at =
        find_in(rows, 0, label).unwrap_or_else(|| panic!("{label} on row 1:\n{}", rows.join("\n")));
    click_at(d, r, at);
}

/// A page with every node, setting, threshold and the FLASH_LAST orbit fed,
/// one tick settled.
pub fn live_page(r: &Handle) -> DringDashboard {
    let mut d = DringDashboard::new(r);
    let s = &mut d.state;
    s.now = now_secs();
    let now = s.now;
    let mut set = |pv: String, v: PvValue| s.feed.ingest(&pv, PvStatus::Connected, Some(v), now);
    for n in NODES {
        set(node_pv(n, "PROCESSING_DONE"), PvValue::Long(1));
        set(node_pv(n, "CONTROLLER_HEARTBEAT"), PvValue::Long(1));
        set(node_pv(n, "LAST_TRIGGER_TIME"), PvValue::Double(1.8e18));
        set(node_pv(n, "READOUT_TIME"), PvValue::Long(2500));
        set(node_pv(n, "PROCESSING_TIME"), PvValue::Long(7500));
        set(node_pv(n, "GATE_MARKER_DELAY"), PvValue::Long(7));
        set(node_pv(n, "GAIN"), PvValue::DoubleArray(vec![1.0; 8]));
        set(node_pv(n, "DELAY"), PvValue::LongArray(vec![0; 8]));
    }
    for name in ["TEST_MODE", "TEST_MODE_EXPIRES"] {
        set(setting_pv(name), PvValue::Long(0));
    }
    set(setting_pv("TEST_MODE_MINUTES"), PvValue::Long(15));
    set(
        setting_pv("TEST_MODE_STATUS"),
        PvValue::String("off".into()),
    );
    for st in bpm_registry::dring::SETTINGS {
        set(setting_pv(st.name), PvValue::Long(100));
    }
    for i in 0..BPM_COUNT {
        set(bpm_pv(bpm_at(i), "THRESHOLD"), PvValue::Long(200));
    }
    let p: Vec<f64> = (0..BPM_COUNT).map(|i| i as f64 / 100.0).collect();
    let name = s.orbit.name();
    set(orbit_pv(&name, "POSITION"), PvValue::DoubleArray(p));
    set(
        orbit_pv(&name, "INTENSITY"),
        PvValue::DoubleArray(vec![1500.0; BPM_COUNT]),
    );
    set(orbit_pv(&name, "EVENT_TIME"), PvValue::Double(1.8e18));
    set(
        orbit_pv(&name, "WINDOW"),
        PvValue::DoubleArray(vec![0.0, 1.0]),
    );
    let now = d.state.now;
    d.state.tick_at(r, now);
    d
}

/// TBT arrays for one BPM, settled.
pub fn feed_turns(d: &mut DringDashboard, r: &Handle, bpm: &str, p: Vec<f64>, i: Vec<f64>) {
    let now = d.state.now;
    let s = &mut d.state;
    let p = PvValue::DoubleArray(p);
    let i = PvValue::DoubleArray(i);
    s.feed
        .ingest(&bpm_pv(bpm, "POSITION"), PvStatus::Connected, Some(p), now);
    s.feed
        .ingest(&bpm_pv(bpm, "INTENSITY"), PvStatus::Connected, Some(i), now);
    d.state.tick_at(r, now);
}

/// Sets `BPM_HUB_TUI_EXPORT_DIR` for one test and puts it back after,
/// holding the environment lock (`test_env::lock`) meanwhile.
pub struct ExportDir {
    old: Option<std::ffi::OsString>,
    pub path: std::path::PathBuf,
    _lock: std::sync::MutexGuard<'static, ()>,
    _gfx: crate::test_env::Gfx,
}

impl ExportDir {
    /// A fresh, empty directory under the system temp dir.
    pub fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("bht-dring-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Self::at(d)
    }

    /// Exactly `path`, which may be a file: an export target that cannot work.
    pub fn at(path: std::path::PathBuf) -> Self {
        // Graphics first, then the environment: the order every test takes
        // them in, so a test that takes `gfx()` around it cannot deadlock.
        let gfx = crate::test_env::gfx();
        let lock = crate::test_env::lock();
        let old = std::env::var_os("BPM_HUB_TUI_EXPORT_DIR");
        std::env::set_var("BPM_HUB_TUI_EXPORT_DIR", &path);
        Self {
            old,
            path,
            _lock: lock,
            _gfx: gfx,
        }
    }

    pub fn files(&self) -> Vec<std::path::PathBuf> {
        let mut v: Vec<_> = std::fs::read_dir(&self.path)
            .map(|r| r.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        v.sort();
        v
    }
}

impl Drop for ExportDir {
    fn drop(&mut self) {
        match self.old.take() {
            Some(v) => std::env::set_var("BPM_HUB_TUI_EXPORT_DIR", v),
            None => std::env::remove_var("BPM_HUB_TUI_EXPORT_DIR"),
        }
        if self.path.is_dir() {
            let _ = std::fs::remove_dir_all(&self.path);
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A new FLASH_LAST orbit, `f(i)` at BPM `i`, settled by one tick.
pub fn feed_orbit(d: &mut DringDashboard, r: &Handle, f: impl Fn(usize) -> f64) {
    let s = &mut d.state;
    let name = s.orbit.name();
    let p: Vec<f64> = (0..BPM_COUNT).map(f).collect();
    let now = s.now;
    s.feed.ingest(
        &orbit_pv(&name, "POSITION"),
        PvStatus::Connected,
        Some(PvValue::DoubleArray(p)),
        now,
    );
    d.state.tick_at(r, now);
}

/// The cell one past the first `needle` on any row, top down, from row `from`.
pub fn find_from(rows: &[String], from: usize, needle: &str) -> (u16, u16) {
    (from..rows.len())
        .find_map(|y| find_in(rows, y, needle))
        .unwrap_or_else(|| panic!("{needle:?} drawn:\n{}", rows.join("\n")))
}
