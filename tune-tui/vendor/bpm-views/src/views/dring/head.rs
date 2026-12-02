//! The page's top row and its footer hints: the view, Pause (`PAUSED
//! HH:MM:SS` while paused), panel, reference, Copy, Export and help chips
//! in the Booster page's order and with its short labels (each a whole
//! target of 3 cells or more, every one drawn at 80 columns), the PV counts,
//! and the hints, which follow an open box. Row 2 (orbit chips, window,
//! Ghosts) is `head_orbit.rs`.

use super::ops::{self, OpsAction};
use super::state::{DringState, Panel, View};
use super::tune_nav::Layer;
use super::ui::{chip_text, fg, put, width_of, Tone};
use super::{Action, DringDashboard};
use crate::theme;
use crate::widgets::chip_row::{self, Labels};
use ratatui::layout::Rect;
use ratatui::Frame;

impl DringDashboard {
    pub fn footer_hints(&self) -> &'static [(&'static str, &'static str)] {
        if self.state.controls.dialog.is_some() {
            return &[("click", "Cancel or confirm"), ("Esc", "cancel")];
        }
        if self.state.controls.input.is_some() {
            return &[("Enter", "accept"), ("Esc", "cancel")];
        }
        if self.state.arm.entry.is_some() {
            return &[("0-9 A-F", "event"), ("Enter", "set"), ("Esc", "cancel")];
        }
        if self.state.ops.picker.is_some() {
            return &[
                ("\u{2191}\u{2193}", "row"),
                ("Enter", "load"),
                ("Esc", "close"),
            ];
        }
        if self.state.ops.axis.is_some() {
            return &[("Enter", "set"), ("Esc", "cancel")];
        }
        match self.tune_layer() {
            Layer::Recent => {
                return &[
                    ("1/2/3", "plot"),
                    ("r", "turns"),
                    ("n", "depth"),
                    ("←→", "shot"),
                    ("p", "pause"),
                    ("End", "live"),
                    ("Esc", "back"),
                ]
            }
            Layer::RecentField => return &[("Enter", "use value"), ("Esc", "cancel")],
            Layer::DateField => return &[("Enter", "before UTC date"), ("Esc", "cancel date")],
            Layer::Confirmation => return &[("click", "Apply shared settings"), ("Esc", "cancel")],
            Layer::PrivateField => {
                return &[("Enter", "stage private value"), ("Esc", "cancel field")]
            }
            Layer::Browser => {
                return &[
                    ("↑↓/PgUp/PgDn", "row/field"),
                    ("Enter", "load/edit"),
                    ("r", "private replay"),
                    ("Esc", "back"),
                ]
            }
            Layer::Field => return &[("Enter", "stage"), ("Esc", "cancel field")],
            Layer::Settings
                if epics_client::read_only::on() || self.state.tune.pending.is_some() =>
            {
                return &[("↑↓", "field"), ("Esc", "back")];
            }
            Layer::Settings => return &[("↑↓", "field"), ("Enter", "edit"), ("Esc", "back")],
            Layer::Details => return &[("↑↓/PgUp/PgDn", "scroll"), ("Esc", "back")],
            _ => {}
        }
        match self.state.view {
            View::Overview => &[
                ("\u{2190}\u{2192}", "node"),
                ("\u{2191}\u{2193}", "BPM"),
                ("Enter", "TBT"),
                ("u", "TUNE"),
                ("p", "pause"),
                ("w", "waterfall"),
                ("y/E", "copy/export"),
                ("R/d", "ref/\u{394}"),
                ("s/T/l", "panels"),
                ("g/G", "ghosts"),
                ("/", "search"),
                ("?", "help"),
            ],
            View::Tbt => &[
                ("\u{2191}\u{2193}", "BPM"),
                ("Space", "pick"),
                ("c", "clear"),
                ("f", "FFT"),
                ("w", "waterfall"),
                ("u", "TUNE"),
                ("p", "pause"),
                ("i/m", "source/gaps"),
                ("a/A", "arm/event"),
                ("0", "reset"),
                ("y/E", "copy/export"),
                ("Esc", "overview"),
                ("?", "help"),
            ],
            View::Donut => &[
                ("drag/wheel", "spin/zoom"),
                (",/.", "orbits"),
                ("h/v/b", "planes"),
                ("0", "reset"),
                ("e", "scale"),
                ("u", "TUNE"),
                ("p", "pause"),
                ("y/E", "copy/export"),
                ("D/Esc", "back"),
                ("?", "help"),
            ],
            View::Tune => &[
                ("x/y/b", "planes"),
                ("←→", "window"),
                ("PgUp/PgDn", "capture"),
                ("End", "live"),
                ("j", "recent injections"),
                ("h/r", "history/replay"),
                ("s", "settings"),
                ("d", "details"),
                ("E", "export"),
                ("p", "pause"),
                ("0", "reset"),
                ("t", "TBT"),
                ("Esc", "overview"),
                ("?", "help"),
            ],
        }
    }

    /// Row 1: views (Overview, TBT, TUNE, 3D in a pixel
    /// terminal only), Pause, panels, references, Δ,
    /// Copy, Export, help; then the PV counts, right-aligned, if there is room.
    /// Labels follow `widgets::chip_row` (Booster's rule). In a pixel terminal
    /// `Test mode`, then the three `… ref` chips shorten first (the 3D chip
    /// takes room); in a text terminal, as in 0.15.0, the `… ref` chips first.
    /// Then the rest right to left; a pause takes its room the same way, so
    /// the labels right of the Pause chip can move.
    pub(super) fn top_chips(&mut self, frame: &mut Frame, area: Rect) {
        let chips = top_row(&self.state);
        let mut labels: Vec<Labels> = chips.iter().map(|c| c.0.clone()).collect();
        let first: &[usize] = if crate::widgets::donut::available() {
            &SHORT_FIRST
        } else {
            &REFS_FIRST
        };
        let mut fit = chip_row::fit_reserved(&labels, area.width, first);
        if fit.1 > area.width {
            // On an 80-column pixel terminal, a timestamped pause takes
            // four more cells than the row has, even without padding.
            if let Some(index) = chips.iter().position(|(_, _, a)| *a == Action::Capture) {
                labels[index].least = "Cap".into();
                fit = chip_row::fit_reserved(&labels, area.width, first);
            }
        }
        let (drawn, used) = fit;
        let modal = self.tune_layer().modal();
        let hits = &mut self.ui.hits;
        let start = hits.len();
        let (y, right) = (area.y, area.x + area.width);
        let mut x = area.x;
        for ((_, tone, action), label) in chips.into_iter().zip(drawn) {
            let tone = if modal && !matches!(tone, Tone::On | Tone::Paused) {
                Tone::Off
            } else {
                tone
            };
            x = chip_text(frame, hits, x, y, right, &label, tone, action);
        }
        if modal {
            hits.truncate(start);
        }
        let (live, pending, lost) = self.state.feed.counts();
        let full = format!("PVs {live} live \u{b7} {pending} pending \u{b7} {lost} lost");
        let lost_only = format!("PVs {live} live \u{b7} {lost} lost");
        let brief = format!("PVs {live} live");
        let mut texts = vec![full];
        if lost > 0 {
            texts.push(lost_only);
        }
        texts.push(brief);
        // Past the drawn row (nothing on row 1 reserves room any more).
        let room = right.saturating_sub(x.max(area.x + used) + 1);
        if let Some(t) = texts.into_iter().find(|t| width_of(t) <= room) {
            let c = if lost > 0 { theme::WARN } else { theme::DIM };
            let w = width_of(&t);
            put(frame, right - w, y, w, &t, fg(c));
        }
    }
}

/// With 3D: Test mode, then Save ref, Load ref and Capture ref.
const SHORT_FIRST: [usize; 4] = [6, 10, 9, 8];

/// In a text terminal: Save ref, Load ref, Capture ref.
const REFS_FIRST: [usize; 3] = [9, 8, 7];

/// Row 1's chips, left to right, each with its labels, tone and action. Dim
/// ones still take a click: it says why.
fn top_row(s: &DringState) -> Vec<(Labels, Tone, Action)> {
    let tone = |on: bool| if on { Tone::On } else { Tone::Plain };
    let tbt = format!("TBT\u{b7}{}", s.tbt.traces().len());
    let mut out = vec![
        (
            Labels::new("Overview", "Over"),
            tone(s.view == View::Overview),
            Action::View(View::Overview),
        ),
        (
            Labels::new(&tbt, &tbt),
            tone(s.view == View::Tbt),
            Action::View(View::Tbt),
        ),
        (
            Labels::new("TUNE", "TUNE"),
            tone(s.view == View::Tune),
            Action::View(View::Tune),
        ),
    ];
    if crate::widgets::donut::available() {
        out.push((
            Labels::new("3D", "3D"),
            tone(s.view == View::Donut),
            Action::View(View::Donut),
        ));
    }
    let live = &s.ops.live;
    let paused = if live.is_paused() {
        Tone::Paused
    } else {
        Tone::Plain
    };
    if s.view == View::Tune {
        let name = if s.tune.browser.following {
            "Pause"
        } else {
            "Recorded"
        };
        out.push((
            Labels::new(name, name),
            if s.tune.browser.following {
                Tone::Plain
            } else {
                Tone::Paused
            },
            Action::Tune(super::tune::TuneAction::CapturePause),
        ));
    } else {
        out.push((live.chip_labels(), paused, Action::Ops(OpsAction::Pause)));
    }
    let help = (
        Labels::new("? help", "?"),
        Tone::Plain,
        Action::Ops(OpsAction::Help),
    );
    if s.view == View::Tune {
        let tone = if ops::copy::main_len(s) > 0 {
            Tone::Plain
        } else {
            Tone::Idle
        };
        for (label, op) in [("Copy", OpsAction::Copy), ("Export", OpsAction::Export)] {
            out.push((Labels::new(label, label), tone, Action::Ops(op)));
        }
        out.push(help);
        return out;
    }
    let has_ref = s.orbit.reference().is_some();
    // Dim without a reference; a click still says why (the orbit notice).
    let delta = if has_ref {
        tone(s.orbit.delta_mode)
    } else {
        Tone::Idle
    };
    let save = if has_ref {
        (Tone::Plain, Action::Ops(OpsAction::SaveRef))
    } else {
        (
            Tone::Idle,
            Action::Ops(OpsAction::Why(ops::refs::SAVE_NEEDS)),
        )
    };
    let copy = if ops::copy::main_len(s) > 0 {
        (Tone::Plain, Action::Ops(OpsAction::Copy))
    } else {
        let why = match s.view {
            View::Overview => "nothing to copy: no BPM matches the filter",
            View::Tbt => "nothing to copy: no turns on screen",
            View::Donut => "nothing to copy: no orbits or no reference yet",
            View::Tune => "nothing to copy: no measured windows",
        };
        (Tone::Idle, Action::Ops(OpsAction::Why(why)))
    };
    let panel = |p: Panel| (tone(s.panel == Some(p)), Action::Panel(p));
    let rows: Vec<(&str, &str, (Tone, Action))> = vec![
        ("Settings", "Set", panel(Panel::Settings)),
        ("Test mode", "Test", panel(Panel::Test)),
        ("Log", "Log", panel(Panel::Log)),
        ("Capture ref", "Capture", (Tone::Plain, Action::Capture)),
        (
            "Load ref",
            "Load",
            (
                tone(s.ops.picker.is_some()),
                Action::Ops(OpsAction::LoadRef),
            ),
        ),
        ("Save ref", "Save", save),
        ("\u{394}", "\u{394}", (delta, Action::Delta)),
        ("Copy", "Copy", copy),
        (
            "Export",
            "Export",
            (Tone::Plain, Action::Ops(OpsAction::Export)),
        ),
    ];
    for (long, short, (tone, action)) in rows {
        out.push((Labels::new(long, short), tone, action));
    }
    out.push(help);
    out
}
