//! The TBT event arm on the Delivery Ring page (`views::event_arm`).
//!
//! A group is a node: its BPMs' POSITION and INTENSITY carry the node's
//! stamp (`digitNN:LAST_TRIGGER_TIME`, when the frame reached the node);
//! nodes differ by up to ~0.6 ms. The user arms on a reset event
//! (`DR_RESETS`, `$9A` by default, the one firing today): each reset has one
//! injection, its `$F6` a few ms later, and `event_arm::DR_RULE` pairs each
//! node's frames with the `$F6`s by order within a burst, never by lag. On
//! any other event it says `not a DR reset event`.

use super::state::{DringState, View};
use bpm_registry::dring::tbt::turn_data;
use bpm_registry::dring::{bpm_at, bpm_pv, NODES, NODE_BPMS};
use bpm_registry::event_arm::{Group, DR_RESETS};

/// The status line's unit.
pub const UNIT: &str = "nodes";

impl DringState {
    /// One group per picked node, in pick order; none outside TBT.
    pub fn arm_groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        if self.view != View::Tbt {
            return groups;
        }
        for t in self.tbt.traces() {
            let bpm = bpm_at(t.0);
            let Some(n) = NODE_BPMS.iter().position(|b| b.contains(&bpm)) else {
                continue;
            };
            let arrays = [bpm_pv(bpm, "POSITION"), bpm_pv(bpm, "INTENSITY")];
            match groups.iter_mut().find(|g| g.name == NODES[n]) {
                Some(g) => g.arrays.extend(arrays),
                None => groups.push(Group {
                    name: NODES[n].to_string(),
                    arrays: arrays.to_vec(),
                    header_pv: None,
                }),
            }
        }
        groups
    }

    /// New picks restart the wait; the warning follows the armed event.
    pub(super) fn sync_arm(&mut self) {
        let g = self.arm_groups();
        if g.as_slice() != self.arm.groups() {
            self.arm.restart(g, Vec::new());
        }
        self.arm.warn =
            (!DR_RESETS.contains(&self.arm.code)).then(|| "not a DR reset event".to_string());
    }

    /// Decides what the arm took in. True when a new shot is shown.
    pub(super) fn arm_tick(&mut self) -> bool {
        let up = self
            .arm
            .clocks()
            .iter()
            .all(|c| self.feed.sample(c).is_some_and(|s| s.connected()));
        let mut pvs: Vec<String> = self
            .arm
            .groups()
            .iter()
            .flat_map(|g| g.arrays.iter().cloned())
            .collect();
        pvs.extend(self.arm.pvs());
        let dropped = self.feed.dropped(&pvs);
        let paused = self.ops.live.is_paused();
        self.arm.tick(self.now, paused, up, dropped)
    }

    /// Armed: each pick's turns are the shown shot's (none until one is).
    pub(super) fn update_armed_turns(&mut self) -> bool {
        let seq = self.arm.shot_seq();
        let mut changed = false;
        let traces: Vec<usize> = self.tbt.traces().iter().map(|t| t.0).collect();
        for i in traces {
            let bpm = bpm_at(i);
            let (p, n) = (bpm_pv(bpm, "POSITION"), bpm_pv(bpm, "INTENSITY"));
            let data = turn_data(bpm, self.arm.array(&p), self.arm.array(&n));
            changed |= self.take_armed_turns(i, seq, data);
        }
        changed
    }
}
