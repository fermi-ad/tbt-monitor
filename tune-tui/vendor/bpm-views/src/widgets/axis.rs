//! Steady plot axes; the box to type a range into is [`crate::widgets::axis_dialog`].
//!
//! Auto is the default. The first data is fitted with [`HEADROOM`] each side,
//! rounded out to nice limits; after that the range holds while the data stays
//! inside it and grows when the data leaves it, but never shrinks by itself, so
//! the axis does not move from pulse to pulse. A set range wins outright until
//! the operator puts the axis back on auto. UI state only: nothing is written.

use crate::widgets::plot::nice_bounds;

pub use crate::widgets::axis_dialog::{AxisDialog, Outcome};

/// Which y axis of a plot: positions on the left, intensity on the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisSide {
    Left,
    Right,
}

/// Room left above and below the data, as a fraction of the span.
pub const HEADROOM: f64 = 0.10;

/// One axis's range: a set range, or the steady automatic one.
#[derive(Debug, Clone, Default)]
pub struct AxisHold {
    manual: Option<[f64; 2]>,
    held: Option<[f64; 2]>,
    /// Fit the next data afresh (Auto or Fit); the old range shows until then.
    refit: bool,
}

/// `d` widened by [`HEADROOM`] of its span (of its size when it is flat).
fn padded(d: [f64; 2]) -> [f64; 2] {
    let span = d[1] - d[0];
    let pad = if span > 0.0 {
        span * HEADROOM
    } else if d[0] != 0.0 {
        d[0].abs() * HEADROOM
    } else {
        1.0
    };
    [d[0] - pad, d[1] + pad]
}

/// Rounded out to nice limits, never inside `b`.
fn rounded(b: [f64; 2]) -> [f64; 2] {
    let n = nice_bounds(b);
    [n[0].min(b[0]), n[1].max(b[1])]
}

impl AxisHold {
    /// The range to draw for this frame's `data` (`None`: nothing finite).
    pub fn resolve(&mut self, data: Option<[f64; 2]>) -> [f64; 2] {
        if let Some(m) = self.manual {
            return m;
        }
        let data = data.filter(|d| d[0].is_finite() && d[1].is_finite() && d[0] <= d[1]);
        let next = match (self.held, data) {
            (_, None) => return self.held.unwrap_or([-1.0, 1.0]),
            (Some(h), Some(d)) if !self.refit => {
                if d[0] >= h[0] && d[1] <= h[1] {
                    return h;
                }
                // The union plus headroom on the side the data left by.
                let u = [h[0].min(d[0]), h[1].max(d[1])];
                let pad = (u[1] - u[0]) * HEADROOM;
                let lo = if d[0] < h[0] { u[0] - pad } else { h[0] };
                let hi = if d[1] > h[1] { u[1] + pad } else { h[1] };
                let r = rounded([lo, hi]);
                [r[0].min(h[0]), r[1].max(h[1])]
            }
            (_, Some(d)) => rounded(padded(d)),
        };
        self.refit = false;
        self.held = Some(next);
        next
    }

    /// Sets the range: both finite and `lo < hi`, or the axis is unchanged.
    pub fn set(&mut self, lo: f64, hi: f64) -> Result<(), String> {
        if !lo.is_finite() || !hi.is_finite() {
            return Err("not a number".into());
        }
        if lo >= hi {
            return Err("min must be below max".into());
        }
        self.manual = Some([lo, hi]);
        Ok(())
    }

    /// Back to auto, fitted afresh to the next data.
    pub fn auto(&mut self) {
        self.manual = None;
        self.refit = true;
    }

    /// On auto, fit afresh to the next data (an orbit or source switch, Δ);
    /// a set range stays.
    pub fn refit(&mut self) {
        if self.manual.is_none() {
            self.refit = true;
        }
    }

    /// Refit once to the data on screen (Fit, or Auto clicked while on auto).
    pub fn fit(&mut self) {
        self.auto();
    }

    pub fn is_set(&self) -> bool {
        self.manual.is_some()
    }

    /// The word on the plot's border.
    pub fn tag(&self) -> &'static str {
        if self.is_set() {
            "set"
        } else {
            "auto"
        }
    }

    /// The set range, else the held automatic one.
    pub fn range(&self) -> Option<[f64; 2]> {
        self.manual.or(self.held)
    }
}

/// `"min max"`, split on spaces, commas or `..`, checked against `limits`.
pub fn parse_range(text: &str, limits: Option<[f64; 2]>) -> Result<[f64; 2], String> {
    let text = text.replace("..", " ");
    let toks: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect();
    if toks.len() != 2 {
        return Err("type two numbers: min max".into());
    }
    let mut v = [0.0; 2];
    for (k, t) in toks.iter().enumerate() {
        v[k] = t
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or_else(|| format!("not a number: {t}"))?;
    }
    if v[0] >= v[1] {
        return Err("min must be below max".into());
    }
    if let Some([a, b]) = limits {
        if v[0] < a || v[1] > b {
            return Err(format!("range is {a} to {b}"));
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pulse sequence of `steady_auto_only_grows`: `(hold, r0, r1)`.
    fn grown() -> (AxisHold, [f64; 2], [f64; 2]) {
        let mut a = AxisHold::default();
        let r0 = a.resolve(Some([-1.0, 1.0]));
        assert!(r0[0] <= -1.1 && r0[1] >= 1.1, "{r0:?}");
        for _ in 0..50 {
            assert_eq!(
                a.resolve(Some([-0.2, 0.2])),
                r0,
                "small data never shrinks it"
            );
        }
        let r1 = a.resolve(Some([-3.0, 0.5]));
        assert!(r1[0] <= -3.3 && r1[1] >= r0[1], "{r1:?}");
        assert_eq!(a.resolve(Some([-0.1, 0.1])), r1);
        (a, r0, r1)
    }

    #[test]
    fn steady_auto_only_grows() {
        let (a, _, r1) = grown();
        assert_eq!(a.tag(), "auto");
        assert_eq!(a.range(), Some(r1));
    }

    #[test]
    fn fit_refits_once() {
        let (mut a, _, r1) = grown();
        a.fit();
        let r = a.resolve(Some([-0.2, 0.2]));
        assert!(r[1] - r[0] < r1[1] - r1[0], "{r:?}");
        assert!(r[0] <= -0.22, "{r:?}");
        assert_eq!(a.resolve(Some([-0.1, 0.1])), r, "and holds again");
    }

    #[test]
    fn refit_fits_afresh_on_auto_and_keeps_a_set_range() {
        let (mut a, _, r1) = grown();
        a.refit();
        let r = a.resolve(Some([-0.2, 0.2]));
        assert!(r[1] - r[0] < r1[1] - r1[0], "{r:?}");
        a.set(2.0, 5.0).unwrap();
        a.refit();
        assert_eq!(
            a.resolve(Some([-9.0, 9.0])),
            [2.0, 5.0],
            "a set range stays"
        );
        assert!(a.is_set());
    }

    #[test]
    fn no_data_holds_and_nothing_held_is_unit() {
        let mut a = AxisHold::default();
        assert_eq!(a.resolve(None), [-1.0, 1.0]);
        assert_eq!(a.range(), None, "the fallback is not stored");
        let r = a.resolve(Some([0.0, 10.0]));
        assert_eq!(a.resolve(None), r, "a gap pulse keeps the range");
        let flat = AxisHold::default().resolve(Some([3.0, 3.0]));
        assert!(flat[0] < 3.0 && flat[1] > 3.0, "{flat:?}");
    }

    #[test]
    fn set_wins_and_auto_returns() {
        let mut a = AxisHold::default();
        a.set(2.0, 5.0).unwrap();
        assert_eq!(a.resolve(Some([-9.0, 9.0])), [2.0, 5.0]);
        assert_eq!(a.tag(), "set");
        assert!(a.is_set());
        a.auto();
        assert_eq!(a.tag(), "auto");
        let r = a.resolve(Some([-9.0, 9.0]));
        assert!(r[0] <= -9.0 && r[1] >= 9.0, "{r:?}");
    }

    #[test]
    fn set_refuses_bad_ranges() {
        let mut a = AxisHold::default();
        assert!(a.set(1.0, 1.0).is_err());
        assert!(a.set(f64::NAN, 1.0).is_err());
        assert!(a.set(0.0, f64::INFINITY).is_err());
        assert!(!a.is_set());
    }

    #[test]
    fn parse_range_explains_itself() {
        assert_eq!(
            parse_range("1", None),
            Err("type two numbers: min max".into())
        );
        assert_eq!(parse_range("a 2", None), Err("not a number: a".into()));
        assert_eq!(
            parse_range("3 1", None),
            Err("min must be below max".into())
        );
        assert_eq!(parse_range("-1.5, 2", None), Ok([-1.5, 2.0]));
        assert_eq!(parse_range("-1.5..2", None), Ok([-1.5, 2.0]));
        assert_eq!(
            parse_range("0.2 0.7", Some([0.0, 0.5])),
            Err("range is 0 to 0.5".into())
        );
        assert_eq!(parse_range("0.1 0.4", Some([0.0, 0.5])), Ok([0.1, 0.4]));
    }
}
