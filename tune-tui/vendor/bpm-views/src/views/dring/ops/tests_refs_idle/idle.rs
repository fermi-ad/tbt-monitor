//! The idle ring: no node triggering is a state, drawn without red; one
//! silent node among triggering ones, and partial no-data, stay faults.

use super::super::super::DringDashboard;
use super::super::test_util::{draw_buf, feed_orbit, find_from, live_page, rows_of, status};
use super::{title_row, H, W};
use crate::test_env::gfx;
use crate::theme;
use bpm_registry::dring::orbit::OrbitState;
use bpm_registry::dring::{bpm_at, node_pv, BPM_COUNT, NODES};
use bpm_registry::status::Health;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

/// The page `secs` later: heartbeats beat, each node's trigger time changes
/// `trigger_age` seconds ago, or never after the first reading when `None`.
fn later(
    d: &mut DringDashboard,
    r: &Handle,
    secs: f64,
    trigger_age: impl Fn(usize) -> Option<f64>,
) {
    let s = &mut d.state;
    s.now += secs;
    let now = s.now;
    for (k, n) in NODES.iter().enumerate() {
        let hb = PvValue::Long(2);
        s.feed.ingest(
            &node_pv(n, "CONTROLLER_HEARTBEAT"),
            PvStatus::Connected,
            Some(hb),
            now,
        );
        if let Some(age) = trigger_age(k) {
            let t = PvValue::Double(1.9e18);
            s.feed.ingest(
                &node_pv(n, "LAST_TRIGGER_TIME"),
                PvStatus::Connected,
                Some(t),
                now - age,
            );
        }
    }
    d.state.tick_at(r, now);
}

fn alert_cells(buf: &ratatui::buffer::Buffer) -> Vec<(u16, u16, String)> {
    let a = buf.area;
    let mut v = Vec::new();
    for y in 3..a.height {
        for x in 0..a.width {
            let c = &buf[(x, y)];
            if c.fg == theme::ALERT {
                v.push((x, y, c.symbol().to_string()));
            }
        }
    }
    v
}

#[test]
fn an_idle_ring_draws_nothing_red() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    later(&mut d, &r, 200.0, |_| None);
    feed_orbit(&mut d, &r, |_| f64::NAN);
    assert!(super::super::ring_idle(&d.state));
    let buf = draw_buf(&mut d, W, H);
    let rows = rows_of(&buf);
    let red = alert_cells(&buf);
    assert!(
        red.is_empty(),
        "red on an idle ring: {red:?}\n{}",
        rows.join("\n")
    );
    assert!(
        status(&rows).contains("ring idle \u{b7} no acquisitions since"),
        "{}",
        rows[2]
    );
    let t = title_row(&rows, "Horizontal");
    assert!(t.contains("no beam in this orbit's window"), "{t}");
}

#[test]
fn one_silent_node_is_still_flagged() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let silent = NODES.iter().position(|n| *n == "digit24").unwrap();
    later(&mut d, &r, 200.0, |k| (k != silent).then_some(3.0));
    assert!(!super::super::ring_idle(&d.state));
    let buf = draw_buf(&mut d, W, H);
    let rows = rows_of(&buf);
    assert!(!status(&rows).contains("ring idle"), "{}", rows[2]);
    let (_, acq_y) = find_from(&rows, 3, "ACQ");
    let error = theme::health_color(Health::Error);
    let dots: Vec<u16> = (0..W)
        .filter(|&x| buf[(x, acq_y)].symbol() == "\u{25cf}" && buf[(x, acq_y)].fg == error)
        .collect();
    assert_eq!(dots.len(), 1, "one red ACQ dot: {dots:?}");
    let head = acq_y - 2;
    let x = dots[0];
    let name = format!("{}{}", buf[(x, head)].symbol(), buf[(x + 1, head)].symbol());
    assert_eq!(name, "24", "under digit24's column");
}

#[test]
fn partial_no_data_stays_red() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let h = OrbitState::plane(false);
    let real: Vec<usize> = h.iter().take(10).copied().collect();
    feed_orbit(
        &mut d,
        &r,
        |i| {
            if real.contains(&i) {
                0.1
            } else {
                f64::NAN
            }
        },
    );
    assert_eq!(BPM_COUNT, 120);
    assert!(bpm_at(real[0]).starts_with('H'));
    let buf = draw_buf(&mut d, W, H);
    let rows = rows_of(&buf);
    let red = alert_cells(&buf);
    assert!(
        red.iter()
            .any(|(_, _, s)| s.chars().all(|c| c.is_ascii_digit())),
        "a red x-label stays: {red:?}"
    );
    let t = title_row(&rows, "Horizontal");
    assert!(!t.contains("no beam in this orbit's window"), "{t}");
}

#[test]
fn the_heartbeat_survives_an_idle_ring_at_80_columns() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    later(&mut d, &r, 200.0, |_| None);
    feed_orbit(&mut d, &r, |_| f64::NAN);
    for paused in [false, true] {
        if paused {
            super::super::axis_live::toggle_pause(&mut d.state);
        }
        for (w, h) in [(80, 24), (100, 30)] {
            let rows = rows_of(&draw_buf(&mut d, w, h));
            assert!(rows[2].contains("idle"), "{}", rows[2]);
            assert!(
                rows[2].contains("builder"),
                "paused {paused} {w}x{h}: {}",
                rows[2]
            );
        }
    }
}

#[test]
fn delta_without_a_reference_says_why_at_80_columns() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    later(&mut d, &r, 1.0, |_| Some(1.0));
    feed_orbit(&mut d, &r, |i| i as f64 * 0.01);
    assert!(d.state.orbit.reference().is_none());
    d.state.toggle_delta();
    let rows = rows_of(&draw_buf(&mut d, 80, 24));
    let note = d.state.orbit.notice.clone().expect("a refusal notice");
    let head: String = note.chars().take(12).collect();
    assert!(rows[2].contains(&head), "{:?} not on {}", head, rows[2]);
}
