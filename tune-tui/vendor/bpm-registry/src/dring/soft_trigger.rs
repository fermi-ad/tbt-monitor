//! The soft trigger: one write of bit 0x10 to `BPM_DIGITAL_STATUS` fires every
//! board of the ring, every time (DeliveryRingBPMs `src/SoftTrigger.hpp`, as
//! `D:BPMSTAT = 16` does from ACNET). The setting's readback only echoes the
//! word, and a repeat leaves it at 16, so it cannot say whether anything fired.
//! A node that fired takes an acquisition, and its `LAST_TRIGGER_TIME` moves:
//! that is what confirms it.

/// The setting the trigger is written to.
pub const TRIGGER_SETTING: &str = "BPM_DIGITAL_STATUS";

/// The control word that fires the ring. No other bit does anything.
pub const TRIGGER_WORD: u32 = 0x10;

/// What a watch says now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FireVerdict {
    /// Not every node has moved yet and the window is still open.
    Wait,
    /// Every watched node fired.
    All { of: usize },
    /// The window closed with some nodes fired, `missing` not.
    Some {
        fired: usize,
        of: usize,
        missing: Vec<usize>,
    },
    /// The window closed with no node fired.
    None { of: usize },
}

/// Each watched node's `LAST_TRIGGER_TIME` when the trigger was sent.
#[derive(Debug, Clone, PartialEq)]
pub struct FireWatch {
    base: Vec<(usize, Option<f64>)>,
}

impl FireWatch {
    /// `base`: node index and its `LAST_TRIGGER_TIME` just before the write
    /// (`None` while it has no value).
    pub fn new(base: Vec<(usize, Option<f64>)>) -> Self {
        Self { base }
    }

    /// How many nodes are watched.
    pub fn of(&self) -> usize {
        self.base.len()
    }

    /// The watched nodes whose trigger time moved. A node with no time before
    /// fired once it has one.
    pub fn fired(&self, time: impl Fn(usize) -> Option<f64>) -> Vec<usize> {
        self.base
            .iter()
            .filter(|(n, before)| match (before, time(*n)) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(b), Some(t)) => t != *b,
            })
            .map(|(n, _)| *n)
            .collect()
    }

    /// The verdict `elapsed` seconds after the write, given `window`.
    pub fn verdict(
        &self,
        time: impl Fn(usize) -> Option<f64>,
        elapsed: f64,
        window: f64,
    ) -> FireVerdict {
        let fired = self.fired(time);
        let of = self.of();
        if fired.len() == of && of > 0 {
            return FireVerdict::All { of };
        }
        if elapsed < window {
            return FireVerdict::Wait;
        }
        if fired.is_empty() {
            return FireVerdict::None { of };
        }
        let missing = self
            .base
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| !fired.contains(n))
            .collect();
        FireVerdict::Some {
            fired: fired.len(),
            of,
            missing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(t: &[(usize, f64)]) -> impl Fn(usize) -> Option<f64> + '_ {
        move |n| t.iter().find(|(m, _)| *m == n).map(|(_, v)| *v)
    }

    #[test]
    fn the_word_is_bit_0x10_of_bpm_digital_status() {
        assert_eq!(TRIGGER_WORD, 16);
        assert_eq!(TRIGGER_SETTING, "BPM_DIGITAL_STATUS");
    }

    #[test]
    fn every_node_moving_is_all_fired_at_once() {
        let w = FireWatch::new(vec![(0, Some(1.0)), (1, Some(1.0))]);
        assert_eq!(
            w.verdict(times(&[(0, 2.0), (1, 3.0)]), 0.5, 10.0),
            FireVerdict::All { of: 2 }
        );
    }

    #[test]
    fn it_waits_while_a_node_has_not_moved_and_the_window_is_open() {
        let w = FireWatch::new(vec![(0, Some(1.0)), (1, Some(1.0))]);
        assert_eq!(
            w.verdict(times(&[(0, 2.0), (1, 1.0)]), 9.9, 10.0),
            FireVerdict::Wait
        );
    }

    #[test]
    fn a_closed_window_names_the_nodes_that_did_not_fire() {
        let w = FireWatch::new(vec![(0, Some(1.0)), (1, Some(1.0)), (2, Some(1.0))]);
        assert_eq!(
            w.verdict(times(&[(0, 2.0), (1, 1.0), (2, 1.0)]), 10.0, 10.0),
            FireVerdict::Some {
                fired: 1,
                of: 3,
                missing: vec![1, 2]
            }
        );
        assert_eq!(
            w.verdict(times(&[(0, 1.0), (1, 1.0), (2, 1.0)]), 10.0, 10.0),
            FireVerdict::None { of: 3 }
        );
    }

    #[test]
    fn a_node_with_no_time_before_fires_once_it_has_one_and_a_lost_one_never_does() {
        let w = FireWatch::new(vec![(0, None), (1, Some(1.0))]);
        assert_eq!(w.fired(times(&[(0, 5.0)])), vec![0]);
        assert!(w.fired(times(&[])).is_empty(), "no value now is no proof");
    }

    #[test]
    fn watching_nothing_never_counts_as_all_fired() {
        let w = FireWatch::new(vec![]);
        assert_eq!(w.verdict(times(&[]), 0.0, 10.0), FireVerdict::Wait);
        assert_eq!(
            w.verdict(times(&[]), 10.0, 10.0),
            FireVerdict::None { of: 0 }
        );
    }
}
