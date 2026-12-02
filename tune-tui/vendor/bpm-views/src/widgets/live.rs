//! Pause / Live: the analysis picture stands still while data keeps arriving.
//! The gate remembers that, since when and the held data's time; each page
//! decides what it holds. The Pause chip is the only paused marker: it reads
//! `PAUSED HH:MM:SS` on amber, and nothing else on the page says PAUSED.
//! UI state only: nothing is written.

use super::chip_row::Labels;
use crate::theme;
use ratatui::style::{Modifier, Style};

/// The word the Pause chip reads while paused.
pub const PAUSED: &str = "PAUSED";

#[derive(Debug, Clone, Default)]
pub struct LiveGate {
    /// When the pause began, and the held data's time (`HH:MM:SS`), if it
    /// has one.
    paused: Option<(f64, Option<String>)>,
}

impl LiveGate {
    /// Holds the picture whose data is from `held` (`HH:MM:SS`), at `at`.
    pub fn pause(&mut self, at: f64, held: Option<String>) {
        self.paused = Some((at, held));
    }

    /// Back to the newest data; true when it was paused.
    pub fn live(&mut self) -> bool {
        self.paused.take().is_some()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.is_some()
    }

    /// When the pause began.
    pub fn since(&self) -> Option<f64> {
        self.paused.as_ref().map(|p| p.0)
    }

    /// The chip, the one place the page says it is paused: `Pause` while
    /// live; `PAUSED HH:MM:SS` (the held data's time) while paused, and
    /// `PAUSED HH:MM` as its least form (`widgets::chip_row`). A click on
    /// either goes the other way. Live keeps every full label it has room
    /// for; a pause takes room from the row's other chips (the page says which
    /// shorten first), never the other way round.
    pub fn chip_labels(&self) -> Labels {
        match &self.paused {
            None => Labels::new("Pause", "Pause"),
            Some((_, None)) => Labels::new(PAUSED, PAUSED),
            Some((_, Some(t))) => timed(t),
        }
    }
}

/// `PAUSED HH:MM:SS`, least `PAUSED HH:MM`.
fn timed(t: &str) -> Labels {
    let full = format!("{PAUSED} {t}");
    let hm: String = t.chars().take(5).collect();
    Labels::with_least(&full, &full, &format!("{PAUSED} {hm}"))
}

/// How the chip looks while paused: ink on amber, bold, a lit chip.
pub fn paused_style() -> Style {
    Style::default()
        .fg(theme::INK)
        .bg(theme::WARN)
        .add_modifier(Modifier::BOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chip_says_paused_and_the_held_time() {
        let mut g = LiveGate::default();
        let bare = |l: Labels| Labels { reserve: None, ..l };
        assert!(g.chip_labels().reserve.is_none(), "live reserves nothing");
        assert_eq!(bare(g.chip_labels()), Labels::new("Pause", "Pause"));
        assert!(!g.is_paused());
        g.pause(5.0, Some("14:02:11".into()));
        assert!(g.is_paused());
        assert_eq!(
            bare(g.chip_labels()),
            Labels::with_least("PAUSED 14:02:11", "PAUSED 14:02:11", "PAUSED 14:02")
        );
        assert_eq!(g.since(), Some(5.0));
        assert!(g.live(), "it was paused");
        assert!(!g.live(), "already live");
        assert_eq!(g.chip_labels().long, "Pause");
        g.pause(0.0, None);
        assert_eq!(
            bare(g.chip_labels()),
            Labels::new("PAUSED", "PAUSED"),
            "no time held"
        );
    }

    #[test]
    fn paused_is_ink_on_amber() {
        let st = paused_style();
        assert_eq!(st.fg, Some(theme::INK));
        assert_eq!(st.bg, Some(theme::WARN));
        assert!(st.add_modifier.contains(Modifier::BOLD));
    }
}
