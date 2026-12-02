use super::*;
use crossterm::event::KeyModifiers;
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

/// Read plotted ink from the terminal's braille cells or the actual Kitty image.
/// Coordinates are fractions of the graph, starting at its bottom left.
fn plotted_points(buf: &Buffer, g: Rect, pixels: bool) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    let mut record = |x, y, w, h| {
        points.push((x as f64 / (w - 1) as f64, 1.0 - y as f64 / (h - 1) as f64));
    };
    let images = tui_gfx::frame_images();
    if pixels {
        assert_eq!(images.len(), 1);
        let (area, pm) = &images[0];
        assert_eq!(*area, g);
        let (w, h) = (pm.width() as usize, pm.height() as usize);
        let (r, g, b) = tui_gfx::paint::rgb_of(theme::PLOT_BG);
        for (i, rgba) in pm.data().chunks_exact(4).enumerate() {
            if rgba[..3] != [r, g, b] {
                record(i % w, i / w, w, h);
            }
        }
    } else {
        assert!(images.is_empty());
        let (w, h) = (usize::from(g.width) * 2, usize::from(g.height) * 4);
        for row in 0..g.height {
            for col in 0..g.width {
                let ch = buf[(g.x + col, g.y + row)].symbol().chars().next().unwrap();
                if !('\u{2801}'..='\u{28ff}').contains(&ch) {
                    continue;
                }
                let mask = (u32::from(ch) - 0x2800) as u8;
                for (dx, dots) in BRAILLE.iter().enumerate() {
                    for (dy, bit) in dots.iter().enumerate() {
                        if mask & bit != 0 {
                            record(usize::from(col) * 2 + dx, usize::from(row) * 4 + dy, w, h);
                        }
                    }
                }
            }
        }
    }
    points
}

fn marked(points: &[(f64, f64)], x: f64, y: f64) -> bool {
    points
        .iter()
        .any(|&(u, v)| (u - x).abs() < 0.012 && (v - y).abs() < 0.03)
}

fn mouse(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn window_centers_gaps_ghosts_and_selection_reach_both_renderers() {
    let xs = [384., 528., 752., 1088., 1600.];
    let ys = [0.2, 0.8, f64::NAN, 0.35, 0.65];
    let ghosts = [vec![f64::NAN, f64::NAN, 0.95, f64::NAN, f64::NAN]];
    let trace = DenseTrace::line("H", theme::ORBIT_H, &ys)
        .coordinates(&xs)
        .ghosts(&ghosts);
    let mut p = tests::plot(vec![trace], ys.len());
    p.x_auto = [320., 1600.];
    let fraction = |turn: f64| (turn - 320.) / 1280.;

    for pixels in [false, true] {
        let _tier = crate::test_env::tier(pixels);
        let _gfx = crate::test_env::drawing();
        let mut st = DensePlotState::new().with_pixels(true);
        st.pin_y(0., 1.);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        tui_gfx::begin_frame();
        term.draw(|f| st.render_with_highlight_x(f, f.area(), &p, Some(1088.)))
            .unwrap();
        let g = st.graph;
        let buf = term.backend().buffer();
        let points = plotted_points(buf, g, pixels);
        for (turn, y) in [
            (384., 0.2),
            (456., 0.5),
            (528., 0.8),
            (1088., 0.35),
            (1600., 0.65),
        ] {
            assert!(
                marked(&points, fraction(turn), y),
                "turn {turn} y {y}, pixels={pixels}"
            );
        }
        assert!(
            marked(&points, fraction(752.), 0.95),
            "ghost at missing center"
        );
        assert!(
            points
                .iter()
                .all(|&(x, y)| !(0.20..0.55).contains(&x) || y > 0.90),
            "live line bridged the missing window, pixels={pixels}"
        );
        let cell = |turn| g.x + (fraction(turn) * f64::from(g.width - 1)).round() as u16;
        let at = cell(1088.);
        assert!(
            (at - 1..=at + 1).any(|col| buf[(col, g.y + 1)].fg == theme::ACCENT),
            "selection at the true center"
        );

        let (col, row) = (cell(752.), g.y + 4);
        st.on_mouse(&mouse(MouseEventKind::Moved, col, row), true);
        tui_gfx::begin_frame();
        term.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let buf = term.backend().buffer();
        let tip: String = (g.x..g.right()).map(|x| buf[(x, g.y)].symbol()).collect();
        assert!(tip.contains("H turn 752: —"), "{tip}");
        st.on_mouse(
            &mouse(MouseEventKind::Down(MouseButton::Left), col, row),
            true,
        );
        let PlotEvent::Clicked(x) = st.on_mouse(
            &mouse(MouseEventKind::Up(MouseButton::Left), col, row),
            true,
        ) else {
            panic!("expected a graph click");
        };
        assert!((x - 752.).abs() <= 1280. / f64::from(g.width - 1) / 2.);
    }
}

#[test]
fn irregular_q_bins_place_bars_and_their_readout_on_the_measured_frequencies() {
    let xs = [0.55, 0.57, 0.71, 0.79];
    let ys = [0.25, f64::NAN, 0.85, 0.45];
    let mut p = tests::plot(
        vec![DenseTrace::bars("Power", theme::ORBIT_I, &ys).coordinates(&xs)],
        ys.len(),
    );
    p.x_axis = XAxis::Tune;
    p.x_auto = [0.5, 0.8];
    let fraction = |q: f64| (q - 0.5) / 0.3;

    for pixels in [false, true] {
        let _tier = crate::test_env::tier(pixels);
        let _gfx = crate::test_env::drawing();
        let mut st = DensePlotState::new().with_pixels(true);
        st.pin_y(0., 1.);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        tui_gfx::begin_frame();
        term.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let g = st.graph;
        let points = plotted_points(term.backend().buffer(), g, pixels);
        for (q, height) in [(0.55, 0.25), (0.71, 0.85), (0.79, 0.45)] {
            assert!(
                marked(&points, fraction(q), height - 0.01),
                "q={q}, pixels={pixels}"
            );
            assert!(marked(&points, fraction(q), 0.05), "baseline at q={q}");
        }
        assert!(!marked(&points, fraction(0.57), 0.10), "missing power");
        let col = g.x + (fraction(0.71) * f64::from(g.width - 1)).round() as u16;
        st.on_mouse(&mouse(MouseEventKind::Moved, col, g.y + 4), true);
        tui_gfx::begin_frame();
        term.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let buf = term.backend().buffer();
        let tip: String = (g.x..g.right()).map(|x| buf[(x, g.y)].symbol()).collect();
        assert!(tip.contains("Power tune 0.7100: 0.850"), "{tip}");
    }
}

#[test]
fn dense_decimation_keeps_separate_runs_in_one_column_and_the_last_sample() {
    // Enough samples to decimate even at native pixel width. The cluster is
    // narrower than a single pixel, while the last known Q is at the right edge.
    let mut xs: Vec<_> = (0..2000).map(|i| 0.6 + f64::from(i) * 1e-8).collect();
    xs.extend([0.71, 0.74, 0.8]);
    let mut ys = vec![f64::NAN; xs.len()];
    ys[10] = 0.20;
    ys[11] = 0.35;
    ys[15] = 0.80;
    *ys.last_mut().unwrap() = 0.50;
    let mut p = tests::plot(
        vec![DenseTrace::line("Q", theme::ORBIT_H, &ys).coordinates(&xs)],
        ys.len(),
    );
    p.x_axis = XAxis::Tune;
    p.x_auto = [0.5, 0.8];
    for pixels in [false, true] {
        let _tier = crate::test_env::tier(pixels);
        let _gfx = crate::test_env::drawing();
        let mut st = DensePlotState::new().with_pixels(true);
        st.pin_y(0., 1.);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        tui_gfx::begin_frame();
        term.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let points = plotted_points(term.backend().buffer(), st.graph, pixels);
        assert!(marked(&points, 1. / 3., 0.27), "the min/max span");
        assert!(marked(&points, 1. / 3., 0.80), "a lone sample after a gap");
        assert!(
            !marked(&points, 1. / 3., 0.55),
            "runs separated by missing data"
        );
        assert!(marked(&points, 1., 0.50), "last bin, pixels={pixels}");
    }
}

#[test]
fn tight_zoom_between_centers_draws_the_same_segment_that_the_axis_fits() {
    let xs = [0.5, 1.0];
    let ys = [0., 8.];
    let mut p = tests::plot(
        vec![DenseTrace::line("Q", theme::ORBIT_H, &ys).coordinates(&xs)],
        ys.len(),
    );
    p.x_axis = XAxis::Tune;
    p.x_auto = [0.5, 1.0];
    let window = [0.734375, 0.75];
    let visible = visible_range(&p.traces, YAxis::Left, window).unwrap();
    assert_eq!(visible, [3.75, 4.0]);
    for pixels in [false, true] {
        let _tier = crate::test_env::tier(pixels);
        let _gfx = crate::test_env::drawing();
        let mut st = DensePlotState::new().with_pixels(true);
        st.vp.set_x(Some(window));
        st.pin_y(visible[0], visible[1]);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        tui_gfx::begin_frame();
        term.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let points = plotted_points(term.backend().buffer(), st.graph, pixels);
        for fraction in [0.05, 0.5, 0.95] {
            assert!(
                marked(&points, fraction, fraction),
                "at {fraction}, pixels={pixels}"
            );
        }
    }
}

#[test]
fn autoscale_uses_visible_coordinates_and_the_length_of_each_ghost() {
    let xs = [384., 512., 896., 1200., 1420., 1800.];
    let ghosts = [vec![100., 200., 2., 4., 8., 3., 999.]];
    let t = DenseTrace::line("H", theme::ORBIT_H, &[100., 200.])
        .coordinates(&xs)
        .ghosts(&ghosts);
    assert_eq!(
        visible_range(&[t], YAxis::Left, [896., 1800.]),
        Some([2., 8.])
    );
    let offset = DenseTrace::line("V", theme::ORBIT_V, &[2., 3., 5.])
        .offset(384.)
        .scale(256.);
    assert_eq!(offset.x_at(2), 896.);
    assert_eq!(offset.nearest(650.), Some(1));
    assert_eq!(
        visible_range(&[offset], YAxis::Left, [384., 896.]),
        Some([2., 5.])
    );

    let xs = [0.5, 0.75, 1.0];
    let t = DenseTrace::line("Q", theme::ORBIT_V, &[0., 8., f64::NAN]).coordinates(&xs);
    assert_eq!(
        visible_range(std::slice::from_ref(&t), YAxis::Left, [0.5625, 0.625]),
        Some([2., 4.])
    );
    assert_eq!(visible_range(&[t], YAxis::Left, [0.8, 0.9]), None);
}
