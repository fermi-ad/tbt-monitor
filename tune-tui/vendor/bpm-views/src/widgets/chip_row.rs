//! Fitting a row of chips into its width, the same way on the Booster and
//! Delivery Ring pages: full labels when they fit; else chips take their
//! short labels one at a time (the ones the page names first, then right to
//! left) until the row fits; else every short label; else the least form (a
//! chip whose label carries a time drops its seconds); then the short and
//! least forms without pads on labels of 4 cells or more (shorter ones keep
//! theirs, so every target is at least 3 cells); last, the least form without
//! pads on 3-cell labels too (`Set`, `Log`: still 3 cells). Chips keep a
//! one-cell gap at every step, so they never merge into one bar.
//!
//! A chip can reserve the room of other labels: it is measured at the wider
//! of the two in every form. Row 1 no longer uses this (live keeps its full
//! labels; a pause takes room from the other chips), but it stays available.

/// One chip's labels, longest first. `least` is `short` for most chips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labels {
    pub long: String,
    pub short: String,
    pub least: String,
    /// Labels whose room this chip keeps, drawn or not.
    pub reserve: Option<Box<Labels>>,
}

impl Labels {
    pub fn new(long: &str, short: &str) -> Self {
        Self::with_least(long, short, short)
    }

    pub fn with_least(long: &str, short: &str, least: &str) -> Self {
        Self {
            long: long.into(),
            short: short.into(),
            least: least.into(),
            reserve: None,
        }
    }

    /// The same labels, fitted as if they were as wide as `other`'s where
    /// those are wider.
    pub fn reserving(mut self, other: Labels) -> Self {
        self.reserve = Some(Box::new(other));
        self
    }
}

fn cells(t: &str) -> u16 {
    t.chars().count().min(usize::from(u16::MAX)) as u16
}

/// Columns the drawn labels take, one-cell gaps between them.
pub fn row_width(labels: &[String]) -> u16 {
    let w: u16 = labels.iter().map(|l| cells(l) + 1).sum();
    w.saturating_sub(1)
}

fn padded(t: &str) -> String {
    format!(" {t} ")
}

/// `t` without pads when it is 4 cells or more, else padded.
fn tight(t: &str) -> String {
    if cells(t) >= 4 {
        t.to_string()
    } else {
        padded(t)
    }
}

/// `t` without pads when it is 3 cells or more, else padded.
fn bare(t: &str) -> String {
    if cells(t) >= 3 {
        t.to_string()
    } else {
        padded(t)
    }
}

/// How one chip is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Long,
    Short,
    Least,
    TightShort,
    TightLeast,
    BareLeast,
}

fn drawn(c: &Labels, f: Form) -> String {
    match f {
        Form::Long => padded(&c.long),
        Form::Short => padded(&c.short),
        Form::Least => padded(&c.least),
        Form::TightShort => tight(&c.short),
        Form::TightLeast => tight(&c.least),
        Form::BareLeast => bare(&c.least),
    }
}

/// The chip's width in form `f`, its reserve included.
fn measured(c: &Labels, f: Form) -> u16 {
    let own = cells(&drawn(c, f));
    c.reserve
        .as_ref()
        .map_or(own, |r| own.max(cells(&drawn(r, f))))
}

/// The labels to draw (pads included) in a row `width` columns wide: the
/// first form that fits, the tightest when none does. Chips shorten one at
/// a time right to left.
pub fn fit(chips: &[Labels], width: u16) -> Vec<String> {
    fit_first(chips, width, &[])
}

/// [`fit`], shortening the chips at `first` (in that order) before the
/// rest.
pub fn fit_first(chips: &[Labels], width: u16, first: &[usize]) -> Vec<String> {
    fit_reserved(chips, width, first).0
}

/// [`fit_first`] and the columns the row is fitted to: what the drawn
/// labels take plus any room a chip reserves. Text after the row starts
/// past it, so it does not move when a reserving chip changes.
pub fn fit_reserved(chips: &[Labels], width: u16, first: &[usize]) -> (Vec<String>, u16) {
    let n = chips.len();
    let order: Vec<usize> = first
        .iter()
        .copied()
        .filter(|&i| i < n)
        .chain((0..n).rev().filter(|i| !first.contains(i)))
        .collect();
    let mut tries = vec![vec![Form::Long; n]];
    let mut graded = vec![Form::Long; n];
    for i in order {
        if chips[i].long != chips[i].short {
            graded[i] = Form::Short;
            tries.push(graded.clone());
        }
    }
    for f in [
        Form::Short,
        Form::Least,
        Form::TightShort,
        Form::TightLeast,
        Form::BareLeast,
    ] {
        tries.push(vec![f; n]);
    }
    let room = |forms: &[Form]| -> u16 {
        let w: u16 = chips
            .iter()
            .zip(forms)
            .map(|(c, f)| measured(c, *f) + 1)
            .sum();
        w.saturating_sub(1)
    };
    let pick = tries
        .iter()
        .find(|forms| room(forms) <= width)
        .unwrap_or_else(|| tries.last().expect("at least one form"));
    let labels = chips.iter().zip(pick).map(|(c, f)| drawn(c, *f)).collect();
    (labels, room(pick))
}

#[cfg(test)]
#[path = "chip_row_tests.rs"]
mod tests;
