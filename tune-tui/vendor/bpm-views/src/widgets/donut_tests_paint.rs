//! The donut's picture: one frame of a full history is cheap on the
//! console, a set scale is exact, loops break where `tui_gfx::donut` breaks
//! them, decimation keeps the newest, and kitty gets one picture.

use super::donut::{draw, DonutState, Hit, Hits};
use super::donut_loops::{pick, runs, MAX_POINTS, NEWEST};
use super::donut_tests::{draw_into, fix, input, rect_of, rows};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::time::{Duration, Instant};
use tui_gfx::camera::View3;
use tui_gfx::donut::{azimuth, loop_segments};

/// Best of 3 draws of 500 orbits of `nb` BPMs per plane, 80x24, text tier.
fn best_draw(nb: usize) -> Duration {
    let fx = fix(500, nb, |o, b| {
        0.3 * (((o * 7 + b * 13) % 17) as f64 / 17.0 - 0.5)
    });
    let mut st = DonutState::new(0.5);
    let _g = crate::test_env::gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let inp = input(&fx);
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let mut hits = Hits::new();
        let t0 = Instant::now();
        t.draw(|f| draw(f, f.area(), &mut st, &inp, &mut hits))
            .unwrap();
        best = best.min(t0.elapsed());
    }
    assert_eq!(st.count, 500);
    best
}

#[test]
fn five_hundred_orbits_draw_fast() {
    let best = best_draw(120);
    assert!(best < Duration::from_millis(50), "best of 3: {best:?}");
}

/// The Delivery Ring's worst case: 60 H + 60 V BPMs, 500 orbits (60 000
/// points, just at the cap, so nothing is thinned).
#[test]
fn delivery_ring_worst_case_draws_fast() {
    let best = best_draw(60);
    assert!(best < Duration::from_millis(50), "best of 3: {best:?}");
}

#[test]
fn scale_set_is_exact() {
    let fx = fix(4, 30, |o, b| if (o + b) % 2 == 0 { 5.0 } else { -5.0 });
    let mut st = DonutState::new(0.5);
    st.scale.set(0.0, 2.0).unwrap();
    let (buf, _) = draw_into(&mut st, &fx, 80, 24);
    assert!(rows(&buf)[0].contains("scale set"), "{:?}", rows(&buf)[0]);
    assert_eq!(st.ring_units(), 0.25 / 2.0);
    // Auto: a quarter of the ring for the largest offset (with headroom).
    let mut st = DonutState::new(0.5);
    draw_into(&mut st, &fx, 80, 24);
    let k = st.ring_units();
    assert!(k > 0.0 && 5.0 * k <= 0.25, "{k}");
    assert!(rows(&draw_into(&mut st, &fx, 80, 24).0)[0].contains("scale auto"));
}

/// The widget walks loops by BPM index (for per-BPM colour); its runs must
/// be the runs `tui_gfx::donut::loop_segments` makes.
#[test]
fn runs_match_loop_segments() {
    let nan = f64::NAN;
    let n = 6;
    let az: Vec<f32> = (0..n).map(|i| azimuth(i, n)).collect();
    let z = vec![0.0; n];
    let cases: [[f64; 6]; 5] = [
        [0.1; 6],
        [nan, 0.1, 0.2, nan, 0.3, 0.4],
        [0.1, 0.2, nan, 0.3, nan, 0.4],
        [nan, 0.1, nan, nan, nan, nan],
        [nan; 6],
    ];
    for r in cases {
        let want = loop_segments(&az, &r, &z, 1.0);
        let ok: Vec<bool> = r.iter().map(|x| x.is_finite()).collect();
        let got: Vec<Vec<[f32; 3]>> = runs(&ok)
            .iter()
            .map(|run| {
                run.iter()
                    .map(|&i| tui_gfx::donut::ring_point(az[i], r[i] as f32, 0.0))
                    .collect()
            })
            .collect();
        assert_eq!(got, want, "{r:?}");
    }
}

#[test]
fn decimation_caps_points_and_keeps_the_newest() {
    assert_eq!(pick(30, 240, MAX_POINTS), (0..30).collect::<Vec<_>>());
    let p = pick(500, 240, MAX_POINTS);
    assert!(p.len() * 240 <= MAX_POINTS, "{} orbits", p.len());
    assert!(
        p.ends_with(&(490..500).collect::<Vec<_>>()),
        "the newest {NEWEST} always"
    );
    assert!(
        p.len() > 100,
        "older ones thinned, not dropped: {}",
        p.len()
    );
    assert!(p.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn kitty_gets_a_picture() {
    let fx = fix(5, 30, |o, b| 0.05 * ((o + b) % 5) as f64);
    let _g = crate::test_env::gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
    tui_gfx::begin_frame();
    let mut st = DonutState::new(0.5);
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut hits = Hits::new();
    let inp = input(&fx);
    t.draw(|f| draw(f, f.area(), &mut st, &inp, &mut hits))
        .unwrap();
    let images = tui_gfx::frame_images();
    st.view = View3::Flat;
    tui_gfx::begin_frame();
    t.draw(|f| draw(f, f.area(), &mut st, &inp, &mut hits))
        .unwrap();
    let flat = tui_gfx::frame_images();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let plot = rect_of(&hits, Hit::Plot);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].0, plot);
    assert_eq!(images[0].1.width(), u32::from(plot.width) * 10);
    let lit = |d: &[u8]| d.chunks(4).filter(|p| p[3] > 0).count();
    assert!(lit(images[0].1.data()) > 500, "a ring is drawn");
    assert_eq!(flat.len(), 1);
    assert!(lit(flat[0].1.data()) > 500, "the flat view is drawn");
}
