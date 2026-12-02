//! Pause/Live on the Delivery Ring page: what holds, what stays live, and
//! what Live brings back, over a registry with no IOC.

use super::super::state::View;
use super::super::{Action, DringDashboard};
use super::copy;
use super::test_util::{
    click_at, click_chip, clipboard, draw, draw_buf, feed_orbit, feed_turns, find_in, key,
    live_page, rows_of, status,
};
use super::OpsAction;
use crate::test_env::gfx;
use bpm_registry::dring::{bpm_at, node_pv, BPM_COUNT, NODES};
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};
use ratatui::layout::Rect;

fn index_of(name: &str) -> usize {
    (0..BPM_COUNT).find(|i| bpm_at(*i) == name).unwrap()
}

/// A sine at tune `q` over 1024 turns, all with beam.
fn tune_turns(q: f64) -> (Vec<f64>, Vec<f64>) {
    let p = (0..1024)
        .map(|t| (t as f64 * q * std::f64::consts::TAU).sin())
        .collect();
    (p, vec![1500.0; 1024])
}

/// The text of the cells inside `r`.
fn region(rows: &[String], r: Rect) -> Vec<String> {
    (r.y..r.y + r.height)
        .map(|y| {
            rows[usize::from(y)]
                .chars()
                .skip(usize::from(r.x))
                .take(usize::from(r.width))
                .collect()
        })
        .collect()
}

/// The legend row of `bpm` in the TBT view.
fn legend_row(rows: &[String], bpm: &str) -> String {
    rows.iter()
        .rev()
        .find(|r| r.contains(&format!("{bpm} ")) && r.contains("  "))
        .cloned()
        .unwrap_or_else(|| panic!("{bpm} legend:\n{}", rows.join("\n")))
}

/// The page on Overview, then TBT with HP101 at tune 0.25 and the FFT on.
fn analysed(r: &Handle) -> (DringDashboard, Vec<String>, Vec<String>) {
    let mut d = live_page(r);
    let rows = draw(&mut d, 140, 40);
    let table = region(&rows, d.ui.table);
    d.state.open_tbt(0, r);
    let (p, i) = tune_turns(0.25);
    feed_turns(&mut d, r, "HP101", p, i);
    d.state.fft.on = true;
    let rows = draw(&mut d, 140, 40);
    (d, table, rows)
}

/// Ten orbits and ten HP101 acquisitions, a tick each.
fn ten_pulses(d: &mut DringDashboard, r: &Handle) {
    for k in 1..=10 {
        d.state.now += 1.0;
        feed_orbit(d, r, move |i| (i as f64 + k as f64) / 10.0);
        // A new acquisition brings both arrays: a new intensity too.
        let (p, i) = tune_turns(0.1 + k as f64 / 100.0);
        let i = i.iter().map(|v| v + k as f64).collect();
        feed_turns(d, r, "HP101", p, i);
    }
}

fn peak(row: &str) -> String {
    row[row
        .find("Q 0.")
        .unwrap_or_else(|| panic!("a tune in {row}"))..]
        .to_string()
}

#[test]
fn paused_view_holds_across_pulses() {
    let r = Registry::spawn();
    let (mut d, table, rows) = analysed(&r);
    let before = peak(&legend_row(&rows, "HP101"));
    let pos0 = d.state.orbit.position(0);
    let turns0 = d.state.turns(0).unwrap().position.clone();
    let version = d.state.turn_version(0);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let rows = draw(&mut d, 140, 40);
    assert!(
        rows[0].contains(" PAUSED "),
        "the chip says so: {}",
        rows[0]
    );
    assert!(!status(&rows).contains("PAUSED"), "{}", rows[2]);
    let hb = node_pv(NODES[0], "CONTROLLER_HEARTBEAT");
    d.state.now += 30.0;
    let late = d.state.node_since_beat(0).unwrap();
    assert!(late >= 30.0, "{late}");
    ten_pulses(&mut d, &r);
    let now = d.state.now;
    d.state
        .feed
        .ingest(&hb, PvStatus::Connected, Some(PvValue::Long(2)), now);
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 140, 40);
    assert_eq!(
        peak(&legend_row(&rows, "HP101")),
        before,
        "the spectrum holds"
    );
    assert_eq!(d.state.orbit.position(0), pos0, "the orbit holds");
    assert_eq!(d.state.turns(0).unwrap().position, turns0, "the turns hold");
    assert_eq!(d.state.turn_version(0), version);
    assert!(
        d.state.node_since_beat(0).unwrap() < 1.0,
        "health stays live"
    );
    d.state.show_view(View::Overview, &r);
    let rows = draw(&mut d, 140, 40);
    assert_eq!(region(&rows, d.ui.table), table, "the BPM table holds");
}

#[test]
fn a_bpm_picked_while_paused_is_not_mixed_in() {
    let r = Registry::spawn();
    let (mut d, _, _) = analysed(&r);
    d.state.fft.on = false;
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let i105 = index_of("HP105");
    d.state.toggle_tbt(i105, &r);
    let (p, i) = tune_turns(0.3);
    feed_turns(&mut d, &r, "HP105", p, i);
    ten_pulses(&mut d, &r);
    let rows = draw(&mut d, 140, 40);
    let row = legend_row(&rows, "HP105");
    assert!(row.contains("picked while paused"), "{row}");
    assert!(d.state.turns(i105).is_none(), "no HP105 arrays are held");
    let t = copy::main_table(&d.state);
    let col = t
        .headers
        .iter()
        .position(|h| h.starts_with("HP105"))
        .unwrap();
    assert!(t.rows.iter().all(|r| r[col].is_empty()), "no HP105 trace");
    d.state.fft.on = true;
    let rows = draw(&mut d, 140, 40);
    let row = legend_row(&rows, "HP105");
    assert!(row.contains("picked while paused"), "FFT on: {row}");
}

#[test]
fn a_pick_still_waiting_at_the_pause_says_live_loads_it() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let i105 = index_of("HP105");
    d.state.open_tbt(i105, &r);
    let now = d.state.now;
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 140, 40);
    assert!(legend_row(&rows, "HP105").contains("waiting"));
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let rows = draw(&mut d, 140, 40);
    let row = legend_row(&rows, "HP105");
    assert!(row.contains("picked while paused"), "{row}");
}

#[test]
fn live_resumes_the_newest() {
    let r = Registry::spawn();
    let (mut d, _, _) = analysed(&r);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let i105 = index_of("HP105");
    d.state.toggle_tbt(i105, &r);
    ten_pulses(&mut d, &r);
    let (p, i) = tune_turns(0.3);
    feed_turns(&mut d, &r, "HP105", p.clone(), i);
    let rows = draw(&mut d, 140, 40);
    click_chip(&mut d, &r, &rows, " PAUSED ");
    assert!(!d.state.ops.live.is_paused(), "a click on PAUSED goes Live");
    let now = d.state.now;
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 140, 40);
    assert!(!rows.join("\n").contains("PAUSED"), "{}", rows[0]);
    assert!(rows[0].contains(" Pause "), "{}", rows[0]);
    assert_eq!(d.state.orbit.position(0), 1.0, "the newest orbit");
    assert_eq!(d.state.turns(i105).unwrap().position, p, "HP105 loaded");
    let newest = tune_turns(0.2).0;
    assert_eq!(d.state.turns(0).unwrap().position, newest, "HP101's newest");
    assert!(peak(&legend_row(&rows, "HP101")).starts_with("Q 0.20"));
}

#[test]
fn paused_copy_and_capture_use_the_frozen_data() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let frozen: Vec<f64> = (0..BPM_COUNT).map(|i| d.state.orbit.position(i)).collect();
    let before = copy::main_table(&d.state);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    feed_orbit(&mut d, &r, |i| 3.0 + i as f64);
    draw(&mut d, 140, 40);
    let _ = crate::term_out::take_writes();
    d.handle_event(&key(KeyCode::Char('y')), &r);
    let w = crate::term_out::take_writes();
    assert_eq!(w.len(), 1);
    let text = clipboard(&w[0]);
    assert_eq!(copy::main_table(&d.state).rows, before.rows);
    for line in text.lines().skip(1) {
        let cells: Vec<&str> = line.split('\t').collect();
        let want = format!("{:.4}", frozen[index_of(cells[0])]);
        assert_eq!(cells[4], want, "{line}");
    }
    d.state.now += 60.0;
    d.handle_event(&key(KeyCode::Char('R')), &r);
    let held = d.state.orbit.event_time.unwrap();
    let stamp = d.state.orbit.reference().unwrap().captured_at;
    assert_eq!(stamp, held, "stamped with the held orbit's event");
    let got = &d.state.orbit.reference().unwrap().position;
    for i in 0..BPM_COUNT {
        assert!(
            got[i] == frozen[i] || (got[i].is_nan() && frozen[i].is_nan()),
            "{i}"
        );
    }
}

#[test]
fn paused_is_said_once_on_its_chip_at_80x24() {
    let r = Registry::spawn();
    let (mut d, _, _) = analysed(&r);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let held = bpm_registry::dring::status::fmt_clock_utc(d.state.orbit.event_time.unwrap());
    for (view, fft, fall) in [
        (View::Overview, false, false),
        (View::Tbt, false, false),
        (View::Tbt, true, false),
        (View::Tbt, true, true),
    ] {
        d.state.show_view(view, &r);
        d.state.fft.on = fft;
        d.state.ops.fall.on = fall;
        let buf = draw_buf(&mut d, 80, 24);
        let rows = rows_of(&buf);
        let at = format!("{view:?} fft {fft} fall {fall}");
        let chip = format!("PAUSED {}", &held[..5]);
        let x = rows[0]
            .find(&chip)
            .unwrap_or_else(|| panic!("{at}: {}", rows[0]));
        let col = rows[0][..x].chars().count() as u16;
        let cell = &buf[(col, 0)];
        assert_eq!(cell.bg, crate::theme::WARN, "{at}: lit amber");
        assert_eq!(cell.fg, crate::theme::INK, "{at}");
        let all = rows.join("\n");
        assert_eq!(
            all.matches("PAUSED").count(),
            1,
            "{at}: once, on the chip:\n{all}"
        );
        for c in buf.content.iter() {
            assert!(!c.symbol().contains('\x1b'), "{at}: ESC in a cell");
        }
        let hit = d.ui.hits.iter().find(|(h, _)| h.y == 0 && h.x == col);
        assert!(
            matches!(hit, Some((_, Action::Ops(OpsAction::Pause)))),
            "{at}: the chip is the Pause target"
        );
    }
    let rows = draw(&mut d, 80, 24);
    click_chip(&mut d, &r, &rows, "PAUSED");
    assert!(!d.state.ops.live.is_paused(), "a click goes Live");
}

#[test]
fn orbit_switch_goes_live() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    assert!(d.state.ops.live.is_paused());
    let rows = draw(&mut d, 140, 40);
    click_at(&mut d, &r, find_in(&rows, 1, " CLOSED ").unwrap());
    assert!(!d.state.ops.live.is_paused());
    let rows = draw(&mut d, 140, 40);
    assert!(status(&rows).contains("Live: orbit changed"), "{}", rows[2]);
}
