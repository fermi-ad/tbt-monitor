//! Row 2: the orbit chips (type, then event for the types that have one), the
//! window (a boxed number is the setting orbit-builder reads; `used` turns
//! amber while it differs), then `Ghosts` and the ghost depth, which act on
//! the Overview plots.
//!
//! The row is laid out in the first of five forms that fits: as it reads in
//! full; without the `ORBIT` word; labels of 4 cells or more unpadded; short
//! type names (`DISP`, `SNAP`, `Ghost`, `dep 16`); event chips 3 cells wide.
//! Each form is tried with the window and `used`, then the window alone, and
//! only when no form fits them is the window left out, so the type and event
//! chips, Ghosts and depth are drawn at 80 columns. When `used` differs from
//! the settings and has no room, a 3-cell amber `≠` chip says so (a click
//! opens Settings). Every target is at least 3 cells, with a gap after it.

use super::state::Panel;
use super::ui::{chip_text, fg, put, width_of, Tone};
use super::{Action, DringDashboard};
use crate::theme;
use bpm_registry::dring::orbit::{OrbitType, ORBIT_EVENTS};
use bpm_registry::dring::setting_pv;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Frame;

/// One form of the row.
#[derive(Clone, Copy)]
struct Form {
    word: bool,
    short: bool,
    tight: bool,
    narrow_events: bool,
}

const FORMS: [Form; 5] = [
    Form {
        word: true,
        short: false,
        tight: false,
        narrow_events: false,
    },
    Form {
        word: false,
        short: false,
        tight: false,
        narrow_events: false,
    },
    Form {
        word: false,
        short: false,
        tight: true,
        narrow_events: false,
    },
    Form {
        word: false,
        short: true,
        tight: true,
        narrow_events: false,
    },
    Form {
        word: false,
        short: true,
        tight: true,
        narrow_events: true,
    },
];

enum Kind {
    Chip(Tone, Action),
    Text(Color),
}

/// Something drawn, `lead` blank cells before it.
struct Piece {
    lead: u16,
    text: String,
    kind: Kind,
}

fn label(form: Form, t: &str) -> String {
    if form.tight && width_of(t) >= 4 {
        t.to_string()
    } else {
        format!(" {t} ")
    }
}

fn short_type(t: OrbitType) -> &'static str {
    match t {
        OrbitType::Display => "DISP",
        OrbitType::Snapshot => "SNAP",
        t => t.label(),
    }
}

/// Columns the pieces take; a chip's trailing gap is not needed at the end.
fn width(pieces: &[Piece]) -> u16 {
    let w: u16 = pieces
        .iter()
        .map(|p| {
            p.lead
                + width_of(&p.text)
                + match p.kind {
                    Kind::Chip(..) => 1,
                    Kind::Text(_) => 0,
                }
        })
        .sum();
    match pieces.last().map(|p| &p.kind) {
        Some(Kind::Chip(..)) => w - 1,
        _ => w,
    }
}

impl DringDashboard {
    fn orbit_pieces(&self, form: Form, window: bool, used: bool) -> Vec<Piece> {
        let s = &self.state;
        let chip = |lead: u16, text: String, tone: Tone, a: Action| Piece {
            lead,
            text,
            kind: Kind::Chip(tone, a),
        };
        let tone = |on: bool| if on { Tone::On } else { Tone::Plain };
        let mut v = Vec::new();
        if form.word {
            v.push(Piece {
                lead: 0,
                text: "ORBIT ".into(),
                kind: Kind::Text(theme::DIM),
            });
        }
        for t in OrbitType::ALL {
            let name = if form.short { short_type(t) } else { t.label() };
            let on = s.orbit.orbit_type == t;
            v.push(chip(0, label(form, name), tone(on), Action::OrbitType(t)));
        }
        let t = s.orbit.orbit_type;
        if t.events() {
            for (k, e) in ORBIT_EVENTS.into_iter().enumerate() {
                let text = if form.narrow_events && width_of(e) < 3 {
                    format!(" {e}")
                } else {
                    label(form, e)
                };
                let lead = u16::from(k == 0);
                v.push(chip(
                    lead,
                    text,
                    tone(s.orbit.event == e),
                    Action::OrbitEvent(e),
                ));
            }
        }
        let mut want = [None, None];
        for (k, part) in [t.start(), t.turns()].into_iter().enumerate() {
            want[k] = Some(match part.setting {
                Some(name) => s.feed.int(&setting_pv(name)).unwrap_or(part.value),
                None => part.value,
            });
        }
        let differs = s
            .orbit
            .window
            .is_some_and(|(st, turns)| want != [Some(st), Some(turns)]);
        if window {
            for (k, part) in [t.start(), t.turns()].into_iter().enumerate() {
                let value = want[k].unwrap_or(part.value);
                let text = format!("{} {value}", part.label);
                let lead = u16::from(k == 0);
                v.push(match part.setting {
                    Some(_) => chip(
                        lead,
                        label(form, &text),
                        Tone::Plain,
                        Action::Panel(Panel::Settings),
                    ),
                    None => Piece {
                        lead,
                        text: format!("{text} "),
                        kind: Kind::Text(theme::FG),
                    },
                });
            }
        }
        if let Some((st, turns)) = s.orbit.window.filter(|_| window && used) {
            let same = want == [Some(st), Some(turns)];
            let plural = if turns == 1 { "" } else { "s" };
            v.push(Piece {
                lead: 0,
                text: format!("used {st} \u{b7} {turns} turn{plural}"),
                kind: Kind::Text(if same { theme::DIM } else { theme::WARN }),
            });
        }
        if differs && !(window && used) {
            // No room for `used`: an amber ≠ says it differs, and opens
            // Settings, where the window is set.
            v.push(chip(
                1,
                " \u{2260} ".into(),
                Tone::Danger,
                Action::Panel(Panel::Settings),
            ));
        }
        let (ghosts, depth) = if form.short {
            ("Ghost", format!("dep {}", s.ghost_depth))
        } else {
            ("Ghosts", format!("depth {}", s.ghost_depth))
        };
        let lead = match v.last().map(|p| &p.kind) {
            Some(Kind::Text(_)) => 2,
            _ => 1,
        };
        v.push(chip(
            lead,
            label(form, ghosts),
            tone(s.ghosts_on),
            Action::Ghosts,
        ));
        v.push(chip(0, label(form, &depth), Tone::Plain, Action::Depth));
        v
    }

    /// The pieces of the first form that fits `w` (see the module's words).
    fn orbit_row_fitted(&self, w: u16) -> Vec<Piece> {
        let tries = FORMS
            .iter()
            .flat_map(|f| [(*f, true, true), (*f, true, false)])
            .chain(FORMS.iter().map(|f| (*f, false, false)));
        for (form, window, used) in tries {
            let p = self.orbit_pieces(form, window, used);
            if width(&p) <= w {
                return p;
            }
        }
        self.orbit_pieces(FORMS[4], false, false)
    }

    pub(super) fn orbit_chips(&mut self, frame: &mut Frame, area: Rect) {
        let pieces = self.orbit_row_fitted(area.width);
        let hits = &mut self.ui.hits;
        let (y, right) = (area.y, area.x + area.width);
        let mut x = area.x;
        for p in pieces {
            x += p.lead;
            match p.kind {
                Kind::Chip(tone, a) => x = chip_text(frame, hits, x, y, right, &p.text, tone, a),
                Kind::Text(c) => x += put(frame, x, y, right.saturating_sub(x), &p.text, fg(c)),
            }
        }
    }
}
