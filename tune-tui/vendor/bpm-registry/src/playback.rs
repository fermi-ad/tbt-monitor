//! Pure playback transport for time-windowed frame buffers (orbit snapshots or
//! waveform slices fetched across `[now − T, now]`). Holds only frame timestamps,
//! the current position, and play state; the view stores the actual frame
//! payloads in a parallel array indexed by `pos()`. Real-time-paced: while
//! playing, the position advances by elapsed wall-clock time mapped onto the
//! frames' own timestamps. It keeps no wall-clock of its own — the caller passes
//! `now_ns` to `tick`.

/// Transport over `n` frames with ascending nanosecond timestamps.
#[derive(Debug, Clone, Default)]
pub struct Transport {
    t_ns: Vec<i64>,
    pos: usize,
    playing: bool,
    /// Wall-clock at the last play/anchor, and the frame time it was anchored to.
    anchor_wall_ns: i64,
    anchor_frame_ns: i64,
    /// Playback speed multiplier (1.0 = real time).
    speed: f64,
}

impl Transport {
    pub fn new() -> Self {
        Self {
            speed: 1.0,
            ..Default::default()
        }
    }

    /// Replace the frame buffer; resets to the first frame, paused.
    pub fn load(&mut self, timestamps: Vec<i64>) {
        self.t_ns = timestamps;
        self.pos = 0;
        self.playing = false;
    }

    pub fn len(&self) -> usize {
        self.t_ns.len()
    }
    pub fn is_empty(&self) -> bool {
        self.t_ns.is_empty()
    }
    pub fn pos(&self) -> usize {
        self.pos
    }
    pub fn is_playing(&self) -> bool {
        self.playing
    }
    pub fn speed(&self) -> f64 {
        self.speed
    }
    pub fn set_speed(&mut self, s: f64) {
        self.speed = s.clamp(0.1, 16.0);
    }

    /// Timestamp of the current frame (0 if empty).
    pub fn current_t(&self) -> i64 {
        self.t_ns.get(self.pos).copied().unwrap_or(0)
    }

    /// Fraction 0..=1 of the way through the window (by frame index).
    pub fn progress(&self) -> f64 {
        if self.t_ns.len() <= 1 {
            0.0
        } else {
            self.pos as f64 / (self.t_ns.len() - 1) as f64
        }
    }

    fn anchor(&mut self, now_ns: i64) {
        self.anchor_wall_ns = now_ns;
        self.anchor_frame_ns = self.current_t();
    }

    /// Start playing. If already at the last frame, restart from the beginning.
    pub fn play(&mut self, now_ns: i64) {
        if self.t_ns.len() <= 1 {
            return;
        }
        if self.pos + 1 >= self.t_ns.len() {
            self.pos = 0;
        }
        self.playing = true;
        self.anchor(now_ns);
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn toggle(&mut self, now_ns: i64) {
        if self.playing {
            self.pause();
        } else {
            self.play(now_ns);
        }
    }

    /// Jump to a frame index (clamped), re-anchoring so play resumes from here.
    pub fn scrub_to(&mut self, idx: usize, now_ns: i64) -> bool {
        if self.t_ns.is_empty() {
            return false;
        }
        let new = idx.min(self.t_ns.len() - 1);
        let changed = new != self.pos;
        self.pos = new;
        self.anchor(now_ns);
        changed
    }

    /// Map a 0..=1 slider fraction to a frame index and jump there.
    pub fn scrub_fraction(&mut self, frac: f64, now_ns: i64) -> bool {
        if self.t_ns.len() <= 1 {
            return false;
        }
        let idx = (frac.clamp(0.0, 1.0) * (self.t_ns.len() - 1) as f64).round() as usize;
        self.scrub_to(idx, now_ns)
    }

    /// Step one frame (paused stepping). Stops playback.
    pub fn step(&mut self, delta: isize, now_ns: i64) -> bool {
        self.playing = false;
        if self.t_ns.is_empty() {
            return false;
        }
        let max = self.t_ns.len() as isize - 1;
        let new = (self.pos as isize + delta).clamp(0, max) as usize;
        let changed = new != self.pos;
        self.pos = new;
        self.anchor(now_ns);
        changed
    }

    /// Advance position to match elapsed wall time. Returns true if the displayed
    /// frame changed (so the caller can mark dirty). Stops at the last frame.
    pub fn tick(&mut self, now_ns: i64) -> bool {
        if !self.playing || self.t_ns.len() <= 1 {
            return false;
        }
        let elapsed = (now_ns - self.anchor_wall_ns).max(0) as f64;
        let target = self.anchor_frame_ns as f64 + elapsed * self.speed;
        // Last frame whose timestamp is <= target.
        let mut new = self.pos;
        while new + 1 < self.t_ns.len() && (self.t_ns[new + 1] as f64) <= target {
            new += 1;
        }
        let changed = new != self.pos;
        self.pos = new;
        if self.pos + 1 >= self.t_ns.len() {
            self.playing = false; // reached the end
            return true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000; // 1 second in ns

    fn evenly_spaced(n: usize) -> Vec<i64> {
        (0..n as i64).map(|i| i * S).collect()
    }

    #[test]
    fn load_resets_to_first_frame_paused() {
        let mut t = Transport::new();
        t.load(evenly_spaced(5));
        assert_eq!(t.len(), 5);
        assert_eq!(t.pos(), 0);
        assert!(!t.is_playing());
        assert_eq!(t.current_t(), 0);
    }

    #[test]
    fn play_advances_in_real_time() {
        let mut t = Transport::new();
        t.load(evenly_spaced(5)); // frames at 0,1,2,3,4 s
        t.play(0);
        assert!(t.is_playing());
        // 2.5 s of wall time → frame 2 (t=2s is the last <= 2.5s).
        assert!(t.tick(2_500_000_000));
        assert_eq!(t.pos(), 2);
        // 4 s → last frame, stops.
        t.tick(4 * S);
        assert_eq!(t.pos(), 4);
        assert!(!t.is_playing());
    }

    #[test]
    fn speed_scales_advance() {
        let mut t = Transport::new();
        t.load(evenly_spaced(11)); // 0..10 s
        t.set_speed(2.0);
        t.play(0);
        t.tick(2 * S); // 2 s wall × 2.0 = frame time 4 s
        assert_eq!(t.pos(), 4);
    }

    #[test]
    fn play_from_end_restarts() {
        let mut t = Transport::new();
        t.load(evenly_spaced(4));
        t.scrub_to(3, 0);
        t.play(10 * S);
        assert_eq!(t.pos(), 0);
        assert!(t.is_playing());
    }

    #[test]
    fn scrub_fraction_maps_and_clamps() {
        let mut t = Transport::new();
        t.load(evenly_spaced(5)); // indices 0..4
        t.scrub_fraction(0.5, 0);
        assert_eq!(t.pos(), 2);
        t.scrub_fraction(2.0, 0); // clamps to 1.0 → last
        assert_eq!(t.pos(), 4);
        assert_eq!(t.progress(), 1.0);
    }

    #[test]
    fn step_pauses_and_clamps() {
        let mut t = Transport::new();
        t.load(evenly_spaced(3));
        t.play(0);
        assert!(t.step(1, 0));
        assert!(!t.is_playing());
        assert_eq!(t.pos(), 1);
        t.step(-5, 0);
        assert_eq!(t.pos(), 0); // clamped
    }

    #[test]
    fn empty_transport_is_inert() {
        let mut t = Transport::new();
        assert!(!t.tick(S));
        t.play(0);
        assert!(!t.is_playing());
        assert_eq!(t.progress(), 0.0);
    }
}
