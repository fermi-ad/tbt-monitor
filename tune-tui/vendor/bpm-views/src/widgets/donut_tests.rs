//! The orbit donut widget: controls at console width, the slider and its
//! count rule. The camera and keys are tested in `donut_tests_keys.rs`, the
//! stats lines in `donut_tests_stats.rs`, the picture (cost, scale, loops,
//! kitty) in `donut_tests_paint.rs`; the fixtures here serve all of them.

use super::donut::{available, draw, key, mouse, DonutInput, DonutState, Hit, Hits, Planes};
use bpm_registry::orbit3d::{Orbit3, RefKind};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::Terminal;
use tui_gfx::camera::View3;

pub(super) struct Fix {
    pub(super) orbits: Vec<Orbit3>,
    pub(super) names: Vec<String>,
    pub(super) ring: Vec<usize>,
    pub(super) reference: Vec<f64>,
    pub(super) kind: RefKind,
}

/// `n` orbits of `nb` BPMs per plane, H = V = `f(orbit, bpm)`, reference 0.
pub(super) fn fix(n: usize, nb: usize, f: impl Fn(usize, usize) -> f64) -> Fix {
    let orbits = (0..n)
        .map(|o| {
            let p: Vec<f64> = (0..nb).map(|b| f(o, b)).collect();
            Orbit3 {
                stamp: o as f64 + 1.0,
                label: format!("o{o}"),
                h: p.clone(),
                v: p,
            }
        })
        .collect();
    Fix {
        orbits,
        names: (0..nb).map(|b| format!("BP{b:03}")).collect(),
        ring: (0..nb).collect(),
        reference: vec![0.0; nb],
        kind: RefKind::Closed("CLOSED_X".into()),
    }
}

pub(super) fn input(fx: &Fix) -> DonutInput<'_> {
    DonutInput {
        orbits: fx.orbits.iter().collect(),
        reference: fx.reference.clone(),
        reference_v: fx.reference.clone(),
        ref_kind: fx.kind.clone(),
        ref_note: None,
        h_names: &fx.names,
        v_names: &fx.names,
        n_ring: fx.names.len(),
        h_ring_index: &fx.ring,
        v_ring_index: &fx.ring,
        paused: false,
    }
}

pub(super) fn draw_into(st: &mut DonutState, fx: &Fix, w: u16, h: u16) -> (Buffer, Hits) {
    let _g = crate::test_env::gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hits = Hits::new();
    let inp = input(fx);
    t.draw(|f| draw(f, f.area(), st, &inp, &mut hits)).unwrap();
    (t.backend().buffer().clone(), hits)
}

pub(super) fn rows(buf: &Buffer) -> Vec<String> {
    let a = buf.area;
    (0..a.height)
        .map(|y| {
            (0..a.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect()
        })
        .collect()
}

pub(super) fn ev(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

pub(super) fn press(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

pub(super) fn rect_of(hits: &Hits, want: Hit) -> Rect {
    hits.iter()
        .find(|(_, h)| *h == want)
        .map(|(r, _)| *r)
        .unwrap_or_else(|| panic!("{want:?}"))
}

pub(super) fn click(st: &mut DonutState, hits: &Hits, x: u16, y: u16, avail: usize) {
    mouse(
        st,
        ev(MouseEventKind::Down(MouseButton::Left), x, y),
        hits,
        avail,
    );
    mouse(
        st,
        ev(MouseEventKind::Up(MouseButton::Left), x, y),
        hits,
        avail,
    );
}

#[test]
fn controls_fit_at_80_columns() {
    let fx = fix(12, 120, |o, b| 0.1 * ((o + b) % 7) as f64);
    let want = [
        Hit::Planes(Planes::H),
        Hit::Planes(Planes::V),
        Hit::Planes(Planes::Both),
        Hit::View(View3::Top),
        Hit::View(View3::Tilt),
        Hit::View(View3::Flat),
        Hit::Scale,
        Hit::Tolerance,
        Hit::Less,
        Hit::More,
        Hit::Slider,
    ];
    for (w, h) in [(80u16, 24u16), (100, 30)] {
        let mut st = DonutState::new(0.5);
        let (buf, hits) = draw_into(&mut st, &fx, w, h);
        for t in want {
            let r = rect_of(&hits, t);
            assert!(r.width >= 3, "{w}x{h} {t:?} is {} cells", r.width);
            assert!(r.x + r.width <= w && r.y < h, "{t:?} {r:?} off the screen");
        }
        for (i, (a, ha)) in hits.iter().enumerate() {
            for (b, hb) in &hits[i + 1..] {
                assert!(
                    a.intersection(*b).is_empty(),
                    "{ha:?} {a:?} overlaps {hb:?} {b:?}"
                );
            }
        }
        for y in 0..h {
            for x in 0..w {
                assert!(!buf[(x, y)].symbol().contains('\x1b'), "ESC at {x},{y}");
            }
        }
    }
}

#[test]
fn slider_click_sets_count() {
    let fx = fix(100, 20, |_, _| 0.1);
    let mut st = DonutState::new(0.5);
    let (_, hits) = draw_into(&mut st, &fx, 80, 24);
    let r = rect_of(&hits, Hit::Slider);
    click(&mut st, &hits, r.x + r.width - 1, r.y, 100);
    assert_eq!(st.count, 100);
    click(&mut st, &hits, r.x, r.y, 100);
    assert_eq!(st.count, 1);
    st.set_count(50, 100);
    key(&mut st, press(KeyCode::Char(',')), 100);
    assert_eq!(st.count, 49);
    key(&mut st, press(KeyCode::Char('.')), 100);
    assert_eq!(st.count, 50);
    key(&mut st, press(KeyCode::End), 100);
    assert_eq!(st.count, 100);
    key(&mut st, press(KeyCode::Home), 100);
    assert_eq!(st.count, 1);
    let more = rect_of(&hits, Hit::More);
    click(&mut st, &hits, more.x + 1, more.y, 100);
    assert_eq!(st.count, 2);
}

#[test]
fn all_follows_new_orbits() {
    let mut st = DonutState::new(0.5);
    st.follow(10);
    assert_eq!(st.count, 10, "a new view starts on all");
    st.follow(11);
    assert_eq!(st.count, 11, "all stays all");
    st.set_count(5, 11);
    st.follow(12);
    assert_eq!(st.count, 5, "a picked count stays");
    st.follow(3);
    assert_eq!(st.count, 3, "clamped to what there is");
    st.follow(0);
    assert_eq!(st.count, 0, "nothing to show");
    st.follow(12);
    assert_eq!(st.count, 5, "the pick survives an empty stack");
    st.set_count(12, 12);
    st.follow(20);
    assert_eq!(st.count, 20, "picking the last one is all again");
    // Through draw too: the page hands over every orbit it has.
    let mut st = DonutState::new(0.5);
    draw_into(&mut st, &fix(10, 8, |_, _| 0.1), 80, 24);
    assert_eq!(st.count, 10);
    let (buf, _) = draw_into(&mut st, &fix(11, 8, |_, _| 0.1), 80, 24);
    assert_eq!(st.count, 11);
    assert!(
        rows(&buf).iter().any(|r| r.contains("11 / 11")),
        "{:#?}",
        rows(&buf)
    );
}

#[test]
fn a_test_with_no_tier_is_in_the_text_tier_whatever_the_mode() {
    // `available` in tests reads only this thread's tier, never the
    // process-wide mode another test may have left set.
    let _g = crate::test_env::gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
    let none = available();
    let px = {
        let _t = crate::test_env::pixels();
        available()
    };
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    assert!(!none, "no tier chosen: text");
    assert!(px, "the pixel tier");
}
