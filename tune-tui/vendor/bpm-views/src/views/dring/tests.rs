//! The page driven the way a person drives it, over a registry that has no IOC.

use super::*;
use crate::views::dring::state::{now_secs, Panel, View};
use bpm_registry::dring::{
    bpm_at, bpm_pv, index_of, node_pv, orbit_pv, setting_pv, BPM_COUNT, NODES, NODE_BPMS,
};
use crossterm::event::{KeyEvent, KeyModifiers, MouseEvent};
use pv_registry::{PvStatus, PvValue, Registry};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(c: KeyCode) -> Event {
    Event::Key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn draw(d: &mut DringDashboard, w: u16, h: u16) -> Vec<String> {
    let _g = crate::test_env::drawing();
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| d.render(f, f.area())).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect()
}

fn find(rows: &[String], needle: &str) -> Option<(u16, u16)> {
    rows.iter().enumerate().find_map(|(y, r)| {
        // Columns, not bytes: the rows hold multi-byte glyphs.
        r.find(needle)
            .map(|b| (r[..b].chars().count() as u16 + 1, y as u16))
    })
}

fn click(d: &mut DringDashboard, r: &Handle, rows: &[String], text: &str) {
    let (x, y) =
        find(rows, text).unwrap_or_else(|| panic!("{text} not on screen:\n{}", rows.join("\n")));
    d.handle_event(&mouse(MouseEventKind::Down(MouseButton::Left), x, y), r);
    d.handle_event(&mouse(MouseEventKind::Up(MouseButton::Left), x, y), r);
}

fn live(d: &mut DringDashboard) {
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
    let p: Vec<f64> = (0..BPM_COUNT)
        .map(|i| {
            if i % 9 == 0 {
                f64::NAN
            } else {
                i as f64 / 100.0
            }
        })
        .collect();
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
}

fn settle(d: &mut DringDashboard, r: &Handle) {
    let now = d.state.now;
    d.state.tick_at(r, now);
}

#[test]
fn every_screen_draws_at_every_size_with_and_without_data() {
    let r = Registry::spawn();
    for with_data in [false, true] {
        let mut d = DringDashboard::new(&r);
        if with_data {
            live(&mut d);
            settle(&mut d, &r);
        }
        for (w, h) in [(20, 5), (40, 10), (80, 24), (120, 40), (240, 70)] {
            for view in [View::Overview, View::Tbt, View::Tune] {
                for panel in [
                    None,
                    Some(Panel::Settings),
                    Some(Panel::Test),
                    Some(Panel::Log),
                ] {
                    for fft in [false, true] {
                        d.state.show_view(view, &r);
                        d.state.panel = panel;
                        d.state.fft.on = fft;
                        draw(&mut d, w, h);
                    }
                }
            }
        }
    }
}

#[test]
fn nothing_is_requested_or_written_by_opening_the_page() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    settle(&mut d, &r);
    draw(&mut d, 120, 40);
    assert!(d.state.writes.latest().is_none());
}

#[test]
fn overview_shows_the_table_with_thresholds_and_the_grid() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    settle(&mut d, &r);
    let rows = draw(&mut d, 180, 50);
    let all = rows.join("\n");
    assert!(all.contains("Overview"));
    assert!(all.contains("Horizontal \u{2014} FLASH_LAST"), "{all}");
    assert!(all.contains("Vertical \u{2014} FLASH_LAST"));
    assert!(all.contains("digit10"));
    let row = rows
        .iter()
        .find(|r| r.contains("HP101") && !r.contains("house") && r.contains("200"));
    assert!(row.is_some(), "HP101 with threshold 200:\n{all}");
    assert!(all.contains("data "), "the summary:\n{all}");
}

#[test]
fn clicking_a_row_selects_and_double_clicking_opens_tbt() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    let rows = draw(&mut d, 180, 50);
    let target = NODE_BPMS[2][0];
    let i = index_of(target).unwrap();
    click(&mut d, &r, &rows, target);
    assert_eq!(d.state.cursor, i);
    assert_eq!(d.state.view, View::Overview);
    let rows = draw(&mut d, 180, 50);
    // The named orbit axis can also label this BPM. Click its table row.
    let (col, row) =
        d.ui.hits
            .iter()
            .find_map(|(rect, action)| {
                matches!(action, Action::Row(n) if *n == i).then_some((rect.x + 1, rect.y))
            })
            .expect("BPM table row");
    assert!(rows[usize::from(row)].contains(target));
    // The draw above is the test's, not the operator's: under a loaded test
    // run it can wait past the double-click window on the drawing lock.
    if let Some((_, row)) = d.last_row {
        d.last_row = Some((std::time::Instant::now(), row));
    }
    d.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), col, row),
        &r,
    );
    assert_eq!(d.state.view, View::Tbt);
    assert!(d.state.tbt.contains(i));
}

#[test]
fn keys_walk_the_page_and_esc_climbs_out() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.handle_event(&key(KeyCode::Right), &r);
    assert_eq!(d.state.node, 1);
    d.handle_event(&key(KeyCode::Enter), &r);
    assert_eq!(d.state.view, View::Tbt);
    assert_eq!(d.state.tbt.traces().len(), 1);
    d.handle_event(&key(KeyCode::Char('l')), &r);
    assert_eq!(d.state.panel, Some(Panel::Log));
    assert!(matches!(
        d.handle_event(&key(KeyCode::Esc), &r),
        DashEvent::Consumed
    ));
    assert_eq!(d.state.panel, None);
    assert!(matches!(
        d.handle_event(&key(KeyCode::Esc), &r),
        DashEvent::Consumed
    ));
    assert_eq!(d.state.view, View::Overview);
    assert!(matches!(
        d.handle_event(&key(KeyCode::Esc), &r),
        DashEvent::NotConsumed
    ));
}

#[test]
fn enter_and_space_never_send_a_write() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    controls::stage_setting(&mut d.state, "DMA_SIZE", "200");
    controls::commit(&mut d.state);
    let rows = draw(&mut d, 120, 40);
    assert!(rows.join("\n").contains("DR:BPM:DMA_SIZE \u{2190} 200"));
    for c in [
        KeyCode::Enter,
        KeyCode::Char(' '),
        KeyCode::Char('y'),
        KeyCode::Tab,
    ] {
        d.handle_event(&key(c), &r);
    }
    assert!(d.state.controls.dialog.is_some(), "still open");
    assert!(d.state.writes.latest().is_none());
    d.handle_event(&key(KeyCode::Esc), &r);
    assert!(d.state.controls.dialog.is_none());
    assert!(d.state.writes.latest().is_none(), "cancelled");
}

#[test]
fn only_the_dialog_button_sends_and_nothing_behind_it_can_be_clicked() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    controls::stage_setting(&mut d.state, "DMA_SIZE", "200");
    controls::commit(&mut d.state);
    let rows = draw(&mut d, 120, 40);
    let (x, y) = find(&rows, "Overview").unwrap();
    d.handle_event(&mouse(MouseEventKind::Down(MouseButton::Left), x, y), &r);
    assert!(d.state.controls.dialog.is_some());
    // The button is on the dialog's last row; the title also says Write.
    let y = rows.iter().rposition(|r| r.contains(" Write ")).unwrap();
    let x = rows[y][..rows[y].find(" Write ").unwrap()].chars().count() as u16 + 1;
    d.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), x, y as u16),
        &r,
    );
    assert!(d.state.controls.dialog.is_none());
    assert_eq!(d.state.writes.latest().unwrap().label, "DMA_SIZE = 200");
}

#[test]
fn a_30_node_write_lists_them_all_even_on_a_short_terminal() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    d.state.controls.gate_all = true;
    controls::stage_gate(&mut d.state, "9");
    controls::commit(&mut d.state);
    let rows = draw(&mut d, 120, 24);
    assert!(find(&rows, " Write ").is_some(), "the button stays in view");
    assert!(rows.join("\n").contains("wheel scrolls"));
    for _ in 0..30 {
        d.handle_event(&mouse(MouseEventKind::ScrollDown, 5, 5), &r);
    }
    let rows = draw(&mut d, 120, 24);
    assert!(rows.join("\n").contains("digit64") || rows.join("\n").contains(NODES[29]));
}

#[test]
fn typing_in_a_box_is_text_not_commands() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.handle_event(&key(KeyCode::Char('/')), &r);
    assert!(d.wants_text());
    for c in "s?t".chars() {
        d.handle_event(&key(KeyCode::Char(c)), &r);
    }
    assert_eq!(d.state.filter.query, "s?t");
    assert_eq!(d.state.panel, None);
    assert_eq!(d.state.view, View::Overview);
    d.handle_event(&key(KeyCode::Esc), &r);
    assert!(!d.wants_text());
    assert_eq!(d.state.filter.query, "");
}

#[test]
fn search_narrows_the_table_as_you_type() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.handle_event(&key(KeyCode::Char('/')), &r);
    for c in "VP3".chars() {
        d.handle_event(&key(KeyCode::Char(c)), &r);
    }
    d.handle_event(&key(KeyCode::Enter), &r);
    assert!(d.state.rows().iter().all(|i| bpm_at(*i).starts_with("VP3")));
    assert!(bpm_at(d.state.cursor).starts_with("VP3"));
}

#[test]
fn a_click_on_a_grid_column_selects_that_node() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    let rows = draw(&mut d, 200, 50);
    click(&mut d, &r, &rows, "64");
    assert_eq!(NODES[d.state.node], "digit64");
}

#[test]
fn orbit_chips_switch_the_orbit_and_its_subscriptions() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    let rows = draw(&mut d, 200, 50);
    click(&mut d, &r, &rows, "CLOSED");
    assert_eq!(d.state.orbit.name(), "CLOSED_LAST");
    let rows = draw(&mut d, 200, 50);
    click(&mut d, &r, &rows, " 9A ");
    assert_eq!(d.state.orbit.name(), "CLOSED_9A");
    assert!(d.state.feed.subscribed(&orbit_pv("CLOSED_9A", "POSITION")));
}

#[test]
fn the_tbt_view_plots_intensity_on_no_beam_turns_and_whole_turn_labels() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    d.state.open_tbt(0, &r);
    let now = d.state.now;
    let (pos, int) = (bpm_pv("HP101", "POSITION"), bpm_pv("HP101", "INTENSITY"));
    let p = vec![999.989990234375; 30000];
    let i = vec![87.0; 30000];
    d.state.feed.ingest(
        &pos,
        PvStatus::Connected,
        Some(PvValue::DoubleArray(p)),
        now,
    );
    d.state.feed.ingest(
        &int,
        PvStatus::Connected,
        Some(PvValue::DoubleArray(i)),
        now,
    );
    settle(&mut d, &r);
    let rows = draw(&mut d, 200, 60);
    let all = rows.join("\n");
    assert!(all.contains("no beam"), "{all}");
    assert!(all.contains("0/30000"), "{all}");
    assert!(all.contains("TBT intensity"));
    let braille = |t: &str| {
        t.chars()
            .filter(|c| ('\u{2801}'..='\u{28ff}').contains(c))
            .count()
    };
    let at = rows
        .iter()
        .position(|r| r.contains("TBT intensity"))
        .unwrap();
    assert!(
        rows[at..].iter().map(|r| braille(r)).sum::<usize>() > 100,
        "bars are drawn"
    );
    assert!(all.contains("10000"));
    assert!(!all.contains("e+") && !all.contains("e4"));
}

#[test]
fn fft_finds_the_tune_of_the_turns_on_screen() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    d.state.open_tbt(0, &r);
    let now = d.state.now;
    let p: Vec<f64> = (0..4096)
        .map(|t| 1.0 + 0.5 * (t as f64 * 0.3125 * std::f64::consts::TAU).sin())
        .collect();
    let (pos, int) = (bpm_pv("HP101", "POSITION"), bpm_pv("HP101", "INTENSITY"));
    d.state.feed.ingest(
        &pos,
        PvStatus::Connected,
        Some(PvValue::DoubleArray(p)),
        now,
    );
    d.state.feed.ingest(
        &int,
        PvStatus::Connected,
        Some(PvValue::DoubleArray(vec![1500.0; 4096])),
        now,
    );
    settle(&mut d, &r);
    draw(&mut d, 200, 60);
    d.handle_event(&key(KeyCode::Char('f')), &r);
    let rows = draw(&mut d, 200, 60);
    let rows2 = draw(&mut d, 200, 60);
    let all = rows2.join("\n");
    assert!(all.contains("Q 0.3125"), "{}", rows.join("\n"));
    assert!(all.contains("(or 0.6875)"), "the alias: {all}");
    assert!(all.contains("amp 0.5"), "{all}");
    assert!(all.contains("FFT position"));
    d.handle_event(&key(KeyCode::Char('i')), &r);
    let all = draw(&mut d, 200, 60).join("\n");
    assert!(all.contains("FFT intensity"), "{all}");
}

#[test]
fn position_and_intensity_share_the_turn_axis() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.open_tbt(0, &r);
    let now = d.state.now;
    let (pos, int) = (bpm_pv("HP101", "POSITION"), bpm_pv("HP101", "INTENSITY"));
    d.state.feed.ingest(
        &pos,
        PvStatus::Connected,
        Some(PvValue::DoubleArray(vec![1.0; 1000])),
        now,
    );
    d.state.feed.ingest(
        &int,
        PvStatus::Connected,
        Some(PvValue::DoubleArray(vec![1500.0; 1000])),
        now,
    );
    d.state.update_turns_for_test();
    let rows = draw(&mut d, 200, 60);
    let y = rows
        .iter()
        .position(|r| r.contains("TBT position"))
        .unwrap() as u16
        + 5;
    d.handle_event(&mouse(MouseEventKind::ScrollUp, 120, y), &r);
    draw(&mut d, 200, 60);
    let (a, b) = (d.state.pos_plot.x_now(), d.state.int_plot.x_now());
    assert_eq!(a, b);
    assert!(a[1] - a[0] < 999.0, "zoomed: {a:?}");
}

#[test]
fn the_test_banner_stays_on_every_view_while_values_are_synthetic() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    let now = d.state.now;
    d.state.feed.ingest(
        &setting_pv("TEST_MODE"),
        PvStatus::Connected,
        Some(PvValue::Long(1)),
        now,
    );
    for v in [View::Overview, View::Tbt, View::Tune] {
        d.state.show_view(v, &r);
        let all = draw(&mut d, 180, 50).join("\n");
        assert!(all.contains("values are synthetic"), "{all}");
    }
}

#[test]
fn test_mode_start_names_what_it_does_before_it_sends() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    d.handle_event(&key(KeyCode::Char('T')), &r);
    let rows = draw(&mut d, 180, 50);
    click(&mut d, &r, &rows, " Start ");
    let d2 = d.state.controls.dialog.as_ref().expect("dialog");
    assert!(d2.plain[0].contains("test signal"));
    assert!(d.state.writes.latest().is_none());
}

#[test]
fn every_test_stage_stays_on_screen_in_a_narrow_panel() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    let now = d.state.now;
    let names = "clock,settings,nodes,ioc,orbits,grafe,acnet";
    let mut set = |leaf: &str, v: PvValue| {
        d.state.feed.ingest(
            &bpm_registry::dring::test_pv(leaf),
            PvStatus::Connected,
            Some(v),
            now,
        )
    };
    set("RESULT", PvValue::Long(1));
    set("STAGES", PvValue::String(names.into()));
    set(
        "STAGE_RESULT",
        PvValue::DoubleArray(vec![1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0]),
    );
    d.state.panel = Some(Panel::Test);
    let all = draw(&mut d, 120, 40).join("\n");
    assert!(all.contains("acnet skipped"), "{all}");
}

#[test]
fn a_tick_with_nothing_changed_leaves_the_plan_alone() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    let builds = d.state.plan_builds;
    let now = d.state.now;
    for k in 0..50 {
        d.state.tick_at(&r, now + f64::from(k) * 0.02);
    }
    assert_eq!(
        d.state.plan_builds, builds,
        "one plan until something changes"
    );
    d.state.open_tbt(0, &r);
    assert_eq!(d.state.plan_builds, builds + 1);
}

#[test]
fn a_refused_reference_says_why_on_screen() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.handle_event(&key(KeyCode::Char('d')), &r);
    let notice = d.state.orbit.notice.clone().expect("a notice");
    assert!(draw(&mut d, 180, 50).join("\n").contains(&notice));
}

#[test]
fn test_mode_draws_the_expected_position_and_intensity_on_the_orbit_plots() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    let now = d.state.now;
    let set = |d: &mut DringDashboard, pv: String, v: PvValue| {
        d.state.feed.ingest(&pv, PvStatus::Connected, Some(v), now)
    };
    set(&mut d, setting_pv("TEST_MODE"), PvValue::Long(1));
    let with_expected = |d: &mut DringDashboard| draw(d, 180, 50).join("\n");
    let before = with_expected(&mut d);
    assert!(
        !before.contains("expected int"),
        "nothing published yet: {before}"
    );
    for leaf in ["EXPECTED_POSITION", "EXPECTED_INTENSITY"] {
        let v = PvValue::DoubleArray(vec![100.0; BPM_COUNT]);
        set(&mut d, bpm_registry::dring::test_pv(leaf), v);
    }
    let after = with_expected(&mut d);
    assert!(after.contains("expected int"), "{after}");
}

#[test]
fn a_setting_is_staged_by_clicking_typing_and_committing() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    d.handle_event(&key(KeyCode::Char('s')), &r);
    let rows = draw(&mut d, 200, 60);
    click(&mut d, &r, &rows, "DMA_SIZE");
    assert!(d.wants_text());
    for _ in 0..8 {
        d.handle_event(&key(KeyCode::Backspace), &r);
    }
    for c in "300".chars() {
        d.handle_event(&key(KeyCode::Char(c)), &r);
    }
    d.handle_event(&key(KeyCode::Enter), &r);
    let rows = draw(&mut d, 200, 60);
    assert!(rows.join("\n").contains("\u{2192} 300"));
    click(&mut d, &r, &rows, " Commit ");
    assert!(d.state.controls.dialog.is_some());
    assert!(d.state.writes.latest().is_none());
}

#[test]
fn the_soft_trigger_is_a_button_in_its_own_box_with_a_confirmation() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    d.handle_event(&key(KeyCode::Char('s')), &r);
    let rows = draw(&mut d, 200, 60);
    let text = rows.join("\n");
    assert!(text.contains("\u{250c} Soft trigger "), "{text}");
    assert!(
        !text.contains("BPM_DIGITAL_STATUS"),
        "no row to type a control word into:\n{text}"
    );
    click(&mut d, &r, &rows, " Trigger all boards ");
    assert!(d.state.controls.dialog.is_some());
    assert!(
        d.state.writes.latest().is_none(),
        "the click opens the dialog"
    );
    let rows = draw(&mut d, 200, 60);
    assert!(rows
        .join("\n")
        .contains("DR:BPM:BPM_DIGITAL_STATUS \u{2190} 16"));
    let y = rows.iter().rposition(|r| r.contains(" Fire ")).unwrap();
    let x = rows[y][..rows[y].find(" Fire ").unwrap()].chars().count() as u16 + 1;
    d.handle_event(
        &mouse(MouseEventKind::Down(MouseButton::Left), x, y as u16),
        &r,
    );
    assert_eq!(d.state.writes.latest().unwrap().label, "soft trigger");
    let rows = draw(&mut d, 200, 60);
    assert!(
        rows.join("\n").contains("waiting for 30 nodes"),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn clicking_a_plot_selects_the_bpm_there_and_a_title_opens_the_y_range() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    live(&mut d);
    settle(&mut d, &r);
    let rows = draw(&mut d, 200, 60);
    let (x, y) = find(&rows, "Vertical").unwrap();
    click(&mut d, &r, &rows, "Vertical");
    assert!(d.wants_text(), "title click at {x},{y}");
    d.handle_event(&key(KeyCode::Esc), &r);
    let g = y + 3;
    d.handle_event(&mouse(MouseEventKind::Down(MouseButton::Left), 150, g), &r);
    d.handle_event(&mouse(MouseEventKind::Up(MouseButton::Left), 150, g), &r);
    assert!(bpm_at(d.state.cursor).starts_with('V'));
}
