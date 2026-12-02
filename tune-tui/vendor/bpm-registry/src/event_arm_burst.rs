//! `Rule::Burst`, the Delivery Ring's: a burst is a run of trigger (`$F6`)
//! events no more than `gap` apart. Once it closes (a later burst began, or
//! no trigger for `DR_QUIET_S`), each node's frames stamped from the burst's
//! first trigger up to the next burst's are taken in stamp order: with as
//! many frames as triggers, the k-th frame is the k-th trigger's, and each
//! frame comes after its trigger. The armed reset's trigger is the one it
//! fired no more than `label` before. Counts that disagree skip the shot
//! (`Incomplete`); a burst with no armed reset is dropped silently.

use super::*;

impl Matcher {
    /// A trigger event's time, `now` the client time it was seen.
    pub fn on_trigger(&mut self, t: Ns, now: f64) {
        if self.triggers.iter().any(|(x, _)| *x == t) {
            return;
        }
        let at = self.triggers.partition_point(|(x, _)| *x < t);
        self.triggers.insert(at, (t, now));
        let newest = self.triggers.back().map_or(t, |x| x.0);
        while self.triggers.front().is_some_and(|x| newest - x.0 > KEEP) {
            self.triggers.pop_front();
        }
    }

    /// Group `g`'s frames stamped in `[from, to)`, oldest first.
    fn frames(&self, g: usize, from: Ns, to: Option<Ns>) -> Vec<Ns> {
        self.shots[g]
            .range(from..)
            .map(|(s, _)| *s)
            .take_while(|s| to.map_or(true, |t| *s < t))
            .collect()
    }

    /// The shot when every group has exactly one frame per trigger, each
    /// after its trigger, and the `k`-th frames are whole and agree.
    fn burst_shot(&self, fs: &[Ns], k: usize, next: Option<Ns>) -> Option<Vec<Ns>> {
        let mut picked = Vec::new();
        for g in 0..self.groups.len() {
            let fr = self.frames(g, fs[0], next);
            if fr.len() != fs.len() || fr.iter().zip(fs).any(|(s, f)| s <= f) {
                return None;
            }
            let s = fr[k];
            self.ready(g, s, &self.shots[g][&s])?;
            picked.push(s);
        }
        let agree = picked
            .iter()
            .all(|s| (s - picked[0]).abs() <= self.rule.agree());
        agree.then_some(picked)
    }

    pub(super) fn poll_burst(&mut self, now: f64, gap: Ns, label: Ns) -> Vec<Outcome> {
        let mut out = Vec::new();
        while let Some(&(f1, _)) = self.triggers.front() {
            let mut n = 1;
            while self
                .triggers
                .get(n)
                .is_some_and(|x| x.0 - self.triggers[n - 1].0 <= gap)
            {
                n += 1;
            }
            let next = self.triggers.get(n).map(|x| x.0);
            let last_seen = self.triggers[n - 1].1;
            if next.is_none() && now - last_seen < DR_QUIET_S {
                break;
            }
            let fs: Vec<Ns> = self.triggers.iter().take(n).map(|x| x.0).collect();
            let k = fs
                .iter()
                .position(|f| self.events.iter().any(|e| e <= f && f - e <= label));
            if let Some(k) = k {
                match self.burst_shot(&fs, k, next) {
                    Some(picked) => {
                        let mut arrays = HashMap::new();
                        for (g, s) in picked.iter().enumerate() {
                            if let Some(x) = self.shots[g].remove(s) {
                                arrays.extend(x.arrays);
                            }
                        }
                        out.push(Outcome::Shot(Shot {
                            event: self
                                .events
                                .iter()
                                .copied()
                                .find(|e| *e <= fs[k] && fs[k] - e <= label)
                                .unwrap_or(fs[k]),
                            instant: picked[0],
                            groups: self.groups.len(),
                            arrays,
                        }));
                    }
                    None if now - last_seen < DR_QUIET_S + self.rule.grace_s() => break,
                    None => out.push(Outcome::Incomplete),
                }
            }
            for g in 0..self.shots.len() {
                let gone = self.frames(g, f1, next);
                for s in gone {
                    self.shots[g].remove(&s);
                }
            }
            self.triggers.drain(..n);
        }
        // Frames no burst can take: before every trigger kept, or with no
        // trigger at all once they are old.
        let front = self.triggers.front().map(|x| x.0);
        for g in 0..self.shots.len() {
            self.shots[g].retain(|s, gs| front.map_or(now - gs.first_seen <= KEEP_S, |f| *s >= f));
        }
        out
    }
}
