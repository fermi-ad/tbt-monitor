//! Row-1 label fitting: the first form that fits, the chips the page names
//! first, reserved widths, the bare last tier, and 3 cells per target.

use super::*;

fn row() -> Vec<Labels> {
    vec![
        Labels::new("Overview", "Over"),
        Labels::with_least("PAUSED 14:02:11", "PAUSED 14:02:11", "PAUSED 14:02"),
        Labels::new("? help", "?"),
    ]
}

#[test]
fn the_first_form_that_fits_is_drawn() {
    let w = |l: &[String]| row_width(l);
    let long = fit(&row(), 200);
    assert_eq!(long, [" Overview ", " PAUSED 14:02:11 ", " ? help "]);
    assert_eq!(w(&long), 37);
    assert_eq!(fit(&row(), 37), long, "exactly fits");
    let one = fit(&row(), 36);
    assert_eq!(
        one,
        [" Overview ", " PAUSED 14:02:11 ", " ? "],
        "right first"
    );
    let short = fit(&row(), w(&one) - 1);
    assert_eq!(short, [" Over ", " PAUSED 14:02:11 ", " ? "]);
    let least = fit(&row(), w(&short) - 1);
    assert_eq!(least, [" Over ", " PAUSED 14:02 ", " ? "]);
    let tight = fit(&row(), w(&least) - 1);
    assert_eq!(tight, ["Over", "PAUSED 14:02:11", " ? "], "short, unpadded");
    let tightest = fit(&row(), w(&tight) - 1);
    assert_eq!(tightest, ["Over", "PAUSED 14:02", " ? "]);
    assert_eq!(fit(&row(), 1), tightest, "the tightest when nothing fits");
}

fn refs() -> Vec<Labels> {
    vec![
        Labels::new("Overview", "Over"),
        Labels::new("Capture ref", "Capture"),
        Labels::new("Load ref", "Load"),
        Labels::new("Log", "Log"),
        Labels::new("? help", "?"),
    ]
}

#[test]
fn chips_shorten_one_at_a_time_the_first_ones_first_then_right_to_left() {
    let first = [2, 1];
    let long = fit_first(&refs(), 200, &first);
    assert_eq!(
        long,
        [
            " Overview ",
            " Capture ref ",
            " Load ref ",
            " Log ",
            " ? help "
        ]
    );
    let w = row_width(&long);
    assert_eq!(
        fit_first(&refs(), w - 1, &first),
        [" Overview ", " Capture ref ", " Load ", " Log ", " ? help "],
        "Load ref first"
    );
    assert_eq!(
        fit_first(&refs(), w - 5, &first),
        [" Overview ", " Capture ", " Load ", " Log ", " ? help "],
        "then Capture ref"
    );
    assert_eq!(
        fit_first(&refs(), w - 9, &first),
        [" Overview ", " Capture ", " Load ", " Log ", " ? "],
        "then right to left: ? help (Log has no short form)"
    );
    assert_eq!(
        fit_first(&refs(), w - 14, &first),
        [" Over ", " Capture ", " Load ", " Log ", " ? "]
    );
    assert_eq!(fit(&refs(), 200), long, "fit: right to left only");
    assert_eq!(
        fit(&refs(), w - 5),
        [" Overview ", " Capture ref ", " Load ref ", " Log ", " ? "]
    );
}

#[test]
fn a_reserved_chip_is_fitted_at_its_reserved_width() {
    let paused = Labels::with_least("PAUSED 14:02:11", "PAUSED 14:02:11", "PAUSED 14:02");
    let live = Labels::new("Pause", "Pause").reserving(paused.clone());
    let row = |c: Labels| {
        let mut v = refs();
        v.insert(1, c);
        v
    };
    for width in 20..80 {
        let a = fit_first(&row(live.clone()), width, &[3, 2]);
        let b = fit_first(&row(paused.clone()), width, &[3, 2]);
        assert_eq!(a.len(), b.len());
        for (k, (x, y)) in a.iter().zip(&b).enumerate() {
            if k != 1 {
                assert_eq!(x, y, "only the reserved chip differs at {width}");
            }
        }
        let (_, used) = fit_reserved(&row(live.clone()), width, &[3, 2]);
        assert_eq!(used, row_width(&b), "the reserved width at {width}");
    }
}

#[test]
fn three_cell_labels_lose_their_pads_last() {
    let row = vec![
        Labels::new("Settings", "Set"),
        Labels::new("3D", "3D"),
        Labels::with_least("PAUSED 14:02:11", "PAUSED 14:02:11", "PAUSED 14:02"),
    ];
    let tight = fit(&row, 24);
    assert_eq!(tight, [" Set ", " 3D ", "PAUSED 14:02"]);
    let bare = fit(&row, 22);
    assert_eq!(bare, ["Set", " 3D ", "PAUSED 14:02"], "3D keeps 4 cells");
    assert_eq!(row_width(&bare), 21);
}

#[test]
fn every_target_keeps_three_cells() {
    for l in fit(&row(), 1) {
        assert!(cells(&l) >= 3, "{l:?}");
    }
}
