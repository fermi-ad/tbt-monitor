//! The donut's stats lines: the verdict against the tolerance (amber when
//! beyond, never red), the reference's name, no verdict without a reference,
//! a calm view with no orbits, a mean reference that follows the count in
//! the same frame, the page's note, and the colour legend.

use super::donut::{draw, DonutState, Hit, Hits, Planes};
use super::donut_paint::bpm_colour;
use super::donut_tests::{click, draw_into, fix, input, rect_of, rows};
use crate::theme;
use bpm_registry::orbit3d::RefKind;
use bpm_registry::orbit3d::{mean_ref, plane_stats, Orbit3};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use ratatui::Terminal;

fn verdict_row(dev: f64) -> (Vec<String>, Buffer, usize) {
    let fx = fix(1, 30, |_, b| if b == 7 { dev } else { 0.05 });
    let mut st = DonutState::new(0.5);
    st.planes = Planes::H;
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    let rs = rows(&buf);
    let y = rs
        .iter()
        .position(|r| r.starts_with("H "))
        .expect("an H stats row");
    (rs, buf, y)
}

#[test]
fn stats_line_says_within_and_beyond() {
    for (dev, word) in [(0.3, "within 0.50 mm"), (0.7, "beyond 0.50 mm")] {
        let (rs, buf, y) = verdict_row(dev);
        assert!(rs[y].contains(word), "{dev}: {:?}", rs[y]);
        assert!(
            rs[y].contains("BP007"),
            "the worst BPM is named: {:?}",
            rs[y]
        );
        for x in 0..buf.area.width {
            let c = &buf[(x, y as u16)];
            assert_ne!(c.fg, theme::ALERT, "{dev}: red at {x}");
            assert_ne!(c.bg, theme::ALERT, "{dev}: red at {x}");
        }
        if dev > 0.5 {
            let x = rs[y].find("beyond").unwrap() as u16;
            assert_eq!(buf[(x, y as u16)].fg, theme::WARN);
        }
    }
}

#[test]
fn mean_reference_is_named() {
    let mut fx = fix(12, 30, |o, _| 0.01 * o as f64);
    fx.kind = RefKind::Mean(12);
    let mut st = DonutState::new(0.5);
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    assert!(
        rows(&buf).iter().any(|r| r.contains("ref: mean of 12")),
        "{:#?}",
        rows(&buf)
    );
}

#[test]
fn no_reference_is_not_within() {
    let mut fx = fix(3, 30, |_, _| 0.1);
    fx.reference = vec![f64::NAN; 30];
    fx.kind = RefKind::None;
    let mut st = DonutState::new(0.5);
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    let rs = rows(&buf);
    assert!(
        rs.iter().any(|r| r.starts_with("H no reference")),
        "{rs:#?}"
    );
    assert!(!rs.iter().any(|r| r.contains("within")), "{rs:#?}");
}

#[test]
fn no_orbits_is_calm() {
    let fx = fix(0, 30, |_, _| 0.0);
    let mut st = DonutState::new(0.5);
    let (buf, hits) = draw_into(&mut st, &fx, 80, 24);
    assert!(
        rows(&buf).iter().any(|r| r.contains("no orbits yet")),
        "{:#?}",
        rows(&buf)
    );
    assert_eq!(st.count, 0);
    let a = buf.area;
    for y in 0..a.height {
        for x in 0..a.width {
            assert_ne!(buf[(x, y)].fg, theme::ALERT, "red at {x},{y}");
            assert_ne!(buf[(x, y)].bg, theme::ALERT, "red at {x},{y}");
        }
    }
    let r = rect_of(&hits, Hit::Slider);
    click(&mut st, &hits, r.x + r.width - 1, r.y, 0);
    assert_eq!(st.count, 0);
}

/// A reference vector with `RefKind::None` still gives no verdict.
#[test]
fn ref_kind_none_has_no_verdict() {
    let mut fx = fix(3, 30, |_, _| 0.1);
    fx.kind = RefKind::None;
    let mut st = DonutState::new(0.5);
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    let rs = rows(&buf);
    assert!(
        rs.iter().any(|r| r.starts_with("H no reference")),
        "{rs:#?}"
    );
    assert!(!rs.iter().any(|r| r.contains("within")), "{rs:#?}");
    assert!(super::donut::stats(&st, &input(&fx), false).is_none());
}

/// `RefKind::None` with a reference vector passed: it is neither drawn nor
/// scaled to (a 20 mm vector would squash 0.1 mm orbits), as under a
/// one-orbit mean.
#[test]
fn no_reference_blanks_a_passed_vector() {
    let mut fx = fix(3, 30, |_, _| 0.1);
    fx.reference = vec![20.0; 30];
    fx.kind = RefKind::Closed("CLOSED_X".into());
    let mut st = DonutState::new(0.5);
    draw_into(&mut st, &fx, 80, 24);
    assert!(st.ring_units() <= 0.25 / 20.0, "{}", st.ring_units());
    for kind in [RefKind::None, RefKind::Mean(1)] {
        fx.kind = kind.clone();
        let mut st = DonutState::new(0.5);
        if kind == RefKind::Mean(1) {
            st.set_count(1, 3);
        }
        draw_into(&mut st, &fx, 80, 24);
        assert!(
            st.ring_units() > 0.25 / 5.0,
            "{kind:?}: {}",
            st.ring_units()
        );
        let r = super::donut_ref::resolve(&st, &input(&fx)).expect("resolved");
        assert!(
            r.reference.is_empty() && r.reference_v.is_empty(),
            "{kind:?}"
        );
    }
}

/// Count on all, an 11th orbit lands: the page built its input from the old
/// count (a stale mean of 10), yet the label, the slider and the band all
/// say 11, because the widget takes the mean itself.
#[test]
fn mean_reference_follows_the_count() {
    let mut fx = fix(10, 30, |o, b| 0.02 * o as f64 + 0.01 * b as f64);
    fx.kind = RefKind::Mean(10);
    let mut st = DonutState::new(0.5);
    draw_into(&mut st, &fx, 80, 24);
    let stale: Vec<&Orbit3> = fx.orbits.iter().collect();
    fx.reference = mean_ref(&stale, false);
    fx.orbits.push(Orbit3 {
        stamp: 99.0,
        label: "new".into(),
        h: vec![0.6; 30],
        v: vec![0.6; 30],
    });
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    let rs = rows(&buf);
    assert!(rs.iter().any(|r| r.contains("ref: mean of 11")), "{rs:#?}");
    assert!(rs.iter().any(|r| r.contains("11 / 11")), "{rs:#?}");
    let all: Vec<&Orbit3> = fx.orbits.iter().collect();
    let want = plane_stats(&all, &mean_ref(&all, false), false, 0.5).unwrap();
    let got = super::donut::stats(&st, &input(&fx), false).unwrap();
    assert_eq!(got, want, "the band is the mean of the 11 shown");
    let h = rs.iter().find(|r| r.starts_with("H ")).unwrap();
    assert!(h.contains(&format!("rms {:.2}", want.rms)), "{h:?}");
    // Under 2 orbits a mean compares an orbit with itself: no verdict.
    st.set_count(1, 11);
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    let rs = rows(&buf);
    assert!(
        rs.iter().any(|r| r.contains("ref: mean needs 2 orbits")),
        "{rs:#?}"
    );
    assert!(!rs
        .iter()
        .any(|r| r.contains("within") || r.contains("beyond")));
}

#[test]
fn ref_note_follows_the_reference_words_calmly() {
    let fx = fix(3, 30, |_, b| if b == 3 { 1.5 } else { 0.1 });
    let mut st = DonutState::new(1.0);
    let _g = crate::test_env::gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let mut hits = Hits::new();
    let mut inp = input(&fx);
    inp.ref_note = Some("(different times)");
    t.draw(|f| draw(f, f.area(), &mut st, &inp, &mut hits))
        .unwrap();
    let buf = t.backend().buffer().clone();
    let rs = rows(&buf);
    let h = rs.iter().find(|r| r.starts_with("H ")).unwrap();
    assert!(
        h.contains("beyond 1.00 mm of closed orbit (different times) \u{b7} rms"),
        "{h:?}"
    );
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            assert_ne!(buf[(x, y)].fg, theme::ALERT, "red at {x},{y}");
            assert_ne!(buf[(x, y)].bg, theme::ALERT, "red at {x},{y}");
        }
    }
}

/// ` 0 `, eight cells on the loops' colours for 0 to tol, ` 0.50 mm`, at the
/// end of the reference line; plain cells, and no target moves.
#[test]
fn legend_on_the_reference_line() {
    let fx = fix(4, 120, |o, b| 0.05 * ((o + b) % 9) as f64);
    let mut st = DonutState::new(0.5);
    let (buf, hits) = draw_into(&mut st, &fx, 80, 24);
    let rs = rows(&buf);
    let y = rs.iter().position(|r| r.starts_with("ref: ")).unwrap();
    assert!(
        rs[y].trim_end().ends_with(" 0          0.50 mm"),
        "{:?}",
        rs[y]
    );
    let x0 = rs[y].trim_end().chars().count() as u16 - 8 - 8;
    for i in 0..8u16 {
        let c = &buf[(x0 + i, y as u16)];
        let [r, g, b] = bpm_colour(0.5 * f64::from(i) / 7.0, 0.5);
        assert_eq!(c.bg, Color::Rgb(r, g, b), "swatch {i}");
        assert_eq!(c.symbol(), " ");
    }
    assert_ne!(
        buf[(x0, y as u16)].bg,
        buf[(x0 + 7, y as u16)].bg,
        "0 and tol differ"
    );
    for (i, (a, ha)) in hits.iter().enumerate() {
        for (b, hb) in &hits[i + 1..] {
            assert!(
                a.intersection(*b).is_empty(),
                "{ha:?} {a:?} overlaps {hb:?} {b:?}"
            );
        }
    }
}
