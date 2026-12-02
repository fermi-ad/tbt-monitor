//! The terminal side of a TUI: setup and the graphics probe ([`term`]),
//! pacing frames to the terminal's answers ([`Pace`]), the frame period
//! ([`Period`]), text byte budgets, the loop's poll, and frame statistics.
//! From plot-tui 0.33.0.

use std::time::{Duration, Instant};

use crossterm::event;

pub mod term;

/// How many of the newest frame times (and terminal waits) are kept for
/// the exit summary: about 55 minutes at 30 frames a second, 400 KB.
pub const RECENT: usize = 100_000;

/// The newest [`RECENT`] values, and how many there were in all (#51:
/// one per frame for the whole session grew about 10 MB a day).
#[derive(Default)]
pub struct Recent {
    pub v: Vec<f32>,
    pub next: usize,
    pub total: u64,
}

impl Recent {
    pub fn push(&mut self, x: f32) {
        if self.v.len() < RECENT {
            self.v.push(x);
        } else {
            self.v[self.next] = x;
            self.next = (self.next + 1) % RECENT;
        }
        self.total += 1;
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn sorted(&self) -> Vec<f32> {
        let mut v = self.v.clone();
        v.sort_by(f32::total_cmp);
        v
    }

    /// `of the newest N` when some were dropped, else nothing.
    pub fn note(&self) -> String {
        if self.total > self.v.len() as u64 {
            format!(" (of the newest {})", self.v.len())
        } else {
            String::new()
        }
    }
}

pub struct FrameStats {
    pub start: Instant,
    pub ms: Recent,
    pub clicks: Vec<String>,
}

impl Default for FrameStats {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameStats {
    pub fn new() -> FrameStats {
        FrameStats {
            start: Instant::now(),
            ms: Recent::default(),
            clicks: Vec::new(),
        }
    }

    pub fn record(&mut self, took: Duration) {
        self.ms.push(took.as_secs_f32() * 1e3);
    }

    /// A mouse press, as the cell it was taken for and the cell size used
    /// (for checking the pixel mouse; the first 32 are kept).
    pub fn click(&mut self, col: u16, row: u16, cell: (u32, u32)) {
        if self.clicks.len() < 32 {
            self.clicks
                .push(format!("({col}, {row}) at {}×{} px a cell", cell.0, cell.1));
        }
    }

    /// One line: frames and their rate, median and 95th percentile frame
    /// time (drawing and writing), and bytes written (images among them).
    pub fn summary(&self, secs: f64, written: u64, images: u64) -> String {
        let v = self.ms.sorted();
        let at = |q: f64| {
            v.get(((v.len() as f64 - 1.0) * q).round() as usize)
                .copied()
                .unwrap_or(0.0)
        };
        let secs = secs.max(1e-3);
        let n = self.ms.total();
        format!(
            "{} frames in {:.1} s ({:.1}/s) · frame median {:.1} ms, 95% {:.1} ms{} · \
             {:.1} MiB written ({:.0} KiB/s), images {:.1} MiB",
            n,
            secs,
            n as f64 / secs,
            at(0.5),
            at(0.95),
            self.ms.note(),
            written as f64 / 1048576.0,
            written as f64 / 1024.0 / secs,
            images as f64 / 1048576.0
        )
    }
}

/// The frame period: about 30 a second where pictures are drawn (a
/// turning 3D view), 20 in the text tiers (an xterm over forwarded X pays
/// for every cell). [`Period`] goes to [`FAST`] when it can.
pub fn frame_budget(pictures: bool) -> Duration {
    Duration::from_millis(if pictures { 33 } else { 50 })
}

/// The picture tier's quick period, about 60 a second (0.32.16): at 30 a
/// short time span scrolls in 3-pixel jumps and every other refresh of a
/// 60 Hz screen repeats the last frame (the user, 2026-11-21: "not very
/// smooth"; measured in the web page: 29.6 moves a second of 3.1 px
/// against 55.9 of 1.6 px).
pub const FAST: Duration = Duration::from_millis(16);
/// A frame costing more than this keeps the period at [`frame_budget`].
pub const FAST_COST: Duration = Duration::from_millis(10);
/// Cheap frames, with the terminal keeping up, for this long before the
/// period goes back to [`FAST`].
pub const CALM: Duration = Duration::from_secs(1);

/// The frame period as it goes: [`FAST`] in the picture tier while frames
/// cost less than [`FAST_COST`] and the terminal is not behind, else
/// [`frame_budget`]. `PLOT_TUI_FPS` (a cap on frames a second, 1 to 60)
/// only ever makes it longer.
pub struct Period {
    pub fast: Duration,
    pub slow: Duration,
    pub cap: Duration,
    pub quick: bool,
    /// Since when the frames have been cheap, while slow.
    pub calm_since: Option<Instant>,
}

impl Period {
    pub fn new(pictures: bool, fps: Option<&str>) -> Period {
        let cap = match fps.and_then(|v| v.trim().parse::<f64>().ok()) {
            Some(f) if f.is_finite() && f > 0.0 => {
                Duration::from_secs_f64(1.0 / f.clamp(1.0, 60.0))
            }
            _ => Duration::ZERO,
        };
        let slow = frame_budget(pictures);
        Period {
            fast: if pictures { FAST } else { slow },
            slow,
            cap,
            quick: true,
            calm_since: None,
        }
    }

    pub fn get(&self) -> Duration {
        (if self.quick { self.fast } else { self.slow }).max(self.cap)
    }

    /// A frame drawn at `now` cost `cost`; `behind` is the pacing's verdict.
    pub fn note(&mut self, cost: Duration, behind: bool, now: Instant) {
        if cost > FAST_COST || behind {
            self.quick = false;
            self.calm_since = None;
        } else if !self.quick {
            let since = *self.calm_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= CALM {
                self.quick = true;
                self.calm_since = None;
            }
        }
    }
}

/// A terminal that answers later than this is behind.
pub const BEHIND: Duration = Duration::from_millis(50);

/// The default text budget, KiB a second (`PLOT_TUI_TEXT_KBPS`): none.
/// Pacing to the terminal already keeps frames from backing up; the W5
/// launcher sets a budget on top as a safeguard for the consoles.
pub const TEXT_KBPS: f64 = 0.0;

/// How long the next text frame waits after one of `bytes`: a frame that
/// repaints most of the screen in color (a heat map, 3D in half blocks)
/// is tens of kilobytes that an xterm over a forwarded X display draws
/// cell by cell, so such views update a few times a second while a time
/// plot (a few hundred bytes a frame) keeps its 20. A second at most; a
/// budget of 0 or less is no budget.
pub fn text_wait(bytes: u64, kib_per_s: f64) -> Duration {
    if kib_per_s <= 0.0 || !kib_per_s.is_finite() {
        return Duration::ZERO;
    }
    Duration::from_secs_f64((bytes as f64 / (kib_per_s * 1024.0)).min(1.0))
}

/// Frames paced to the terminal. Before a frame is drawn the loop
/// waits for the terminal's answer to a cursor-position request sent
/// before the frame that went last, so at most two frames are ever on
/// their way: a terminal (or a link) that cannot keep up gets fewer
/// frames, and 3D at half resolution, instead of a backlog that makes the
/// picture trail the data. Every tier is paced (the console xterm too).
/// `PLOT_TUI_PACE=off` turns it off; a terminal that does not answer
/// within two seconds turns it off too.
pub struct Pace {
    pub on: bool,
    /// How long each answer was waited for, ms (the newest [`RECENT`]).
    pub waits: Recent,
    /// Answers that arrived as keystrokes and were taken out.
    pub leaked: usize,
    /// When each request not yet answered was sent, the oldest first.
    pub sent: std::collections::VecDeque<Instant>,
    /// Frames in a row that had to wait for their answer.
    pub waited_running: u32,
    /// The most requests that were ever out at once.
    pub window: usize,
    /// The quickest an awaited answer ever came back: the link's delay.
    pub base: Option<Duration>,
}

/// A wait longer than this counts as having had to wait.
pub const WAITED: Duration = Duration::from_millis(2);
/// While answers come back within this much more than the quickest one
/// ever did (the link's own delay), a wait is the link's and one more
/// frame may be in flight.
pub const LATENCY_SLACK: Duration = Duration::from_millis(150);
/// The most frames in flight (half a second's worth).
pub const WINDOW_MAX: usize = 16;

/// What a wait says: the terminal is behind (3D at half resolution), and
/// one more request should go out (a frame more in flight).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Verdict {
    pub behind: bool,
    pub more: bool,
}

impl Pace {
    pub fn new(setting: Option<&str>) -> Pace {
        Pace {
            on: !matches!(setting, Some("off" | "0" | "no")),
            waits: Recent::default(),
            leaked: 0,
            sent: std::collections::VecDeque::new(),
            waited_running: 0,
            window: 0,
            base: None,
        }
    }

    /// One request ahead, so each wait is for an earlier frame's request.
    pub fn prime(&mut self, out: &mut impl std::io::Write, now: Instant) -> std::io::Result<()> {
        if self.on {
            out.write_all(b"\x1b[6n")?;
            out.flush()?;
            self.asked(now);
        }
        Ok(())
    }

    /// A request went out (the one the wait itself sends, too).
    pub fn asked(&mut self, now: Instant) {
        self.sent.push_back(now);
        self.window = self.window.max(self.sent.len());
    }

    /// An answer was used up somewhere else (it leaked in as keys, or
    /// another reader took it).
    pub fn lost(&mut self) {
        self.sent.pop_front();
    }

    /// The wait's outcome at `now`: `Err` (no answer) ends the pacing.
    ///
    /// Two frames are in flight to begin with. Over a link with delay that
    /// is not enough: every frame then waits for an answer that is merely
    /// on its way, and the frame rate falls to two per round trip. So a
    /// wait three frames running, with answers still coming back about as
    /// quickly as the quickest ever did (within [`LATENCY_SLACK`]), puts
    /// one more frame in flight, until the waits stop. A terminal that is
    /// slow to draw answers later the more it is sent, so there the window
    /// stops growing, and it is behind.
    pub fn note(&mut self, waited: Result<Duration, ()>, now: Instant) -> Verdict {
        let Ok(d) = waited else {
            self.on = false;
            self.sent.clear();
            return Verdict::default();
        };
        self.waits.push(d.as_secs_f32() * 1e3);
        let latency = self
            .sent
            .pop_front()
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        if d > WAITED {
            self.waited_running += 1;
            // Awaited, so it arrived just now: its age is the round trip.
            self.base = Some(self.base.map_or(latency, |b| b.min(latency)));
        } else {
            self.waited_running = 0;
        }
        let quick = latency < self.base.unwrap_or(Duration::ZERO) + LATENCY_SLACK;
        let more = self.waited_running >= 3 && quick && self.sent.len() < WINDOW_MAX;
        if more {
            self.waited_running = 0;
        }
        Verdict {
            behind: d > BEHIND && !quick,
            more,
        }
    }

    pub fn summary(&self) -> Option<String> {
        let v = self.waits.sorted();
        if v.is_empty() {
            return None;
        }
        let at = |q: f64| v[((v.len() as f64 - 1.0) * q).round() as usize];
        Some(
            format!(
                "terminal answered in {:.1} ms (median), {:.1} ms (95%){}{}{}",
                at(0.5),
                at(0.95),
                self.waits.note(),
                if self.on {
                    ""
                } else {
                    ", then stopped answering"
                },
                match self.leaked {
                    0 => String::new(),
                    n => format!("; {n} answers came in as keystrokes and were dropped"),
                }
            ) + &format!("; up to {} frames in flight", self.window.max(1)),
        )
    }
}

/// Cursor-position replies that came through as keystrokes, taken out of
/// `events`; how many. crossterm hands an Esc that ends a read to the
/// program as the Esc key, and the rest of the reply (`[12;40R`) follows
/// as typed characters: its digits would switch views and its Esc close a
/// box. The joiner passes such a run on whole, so it is found whole.
pub fn drop_leaked_replies(events: &mut Vec<event::Event>) -> usize {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
    let ch = |e: &event::Event| match e {
        event::Event::Key(KeyEvent {
            code: KeyCode::Char(c),
            kind: KeyEventKind::Press,
            ..
        }) => Some(*c),
        _ => None,
    };
    let esc = |e: &event::Event| {
        matches!(
            e,
            event::Event::Key(KeyEvent {
                code: KeyCode::Esc,
                kind: KeyEventKind::Press,
                ..
            })
        )
    };
    let mut found = 0;
    let mut i = 0;
    while i < events.len() {
        if esc(&events[i]) {
            // Esc [ digits ; digits R
            let text: String = events[i + 1..].iter().map_while(ch).take(16).collect();
            let len = text.strip_prefix('[').and_then(|rest| {
                let end = rest.find('R')?;
                let (r, c) = rest[..end].split_once(';')?;
                let num = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
                (num(r) && num(c)).then_some(end + 2)
            });
            if let Some(len) = len {
                events.drain(i..=i + len);
                found += 1;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// Wait for the terminal's next cursor-position answer (crossterm sends a
/// request of its own first, which the next wait collects).
// `Err` only says the terminal did not answer; there is nothing more to
// tell ([`Pace::note`] takes it so).
#[allow(clippy::result_unit_err)]
pub fn wait_for_terminal() -> Result<Duration, ()> {
    let t = Instant::now();
    crossterm::cursor::position()
        .map(|_| t.elapsed())
        .map_err(|_| ())
}

/// How long after a resize the terminal is asked for the cell size (a
/// dragged window sends many).
pub const RESIZE_SETTLE: Duration = Duration::from_millis(150);

/// How often the loop looks at the data while it changes, also while a
/// frame waits for its turn (#27: a held frame used to stop the reading,
/// and a 700 Hz PV overflowed its queue of 256 behind a 0.6 s text hold).
pub const POLL: Duration = Duration::from_millis(10);
/// How often once nothing has changed for [`QUIET`] (#50).
pub const QUIET_POLL: Duration = Duration::from_millis(50);
pub const QUIET: Duration = Duration::from_secs(1);

/// The poll, after `quiet` with nothing to draw.
pub fn poll_for(quiet: Duration) -> Duration {
    if quiet >= QUIET {
        QUIET_POLL
    } else {
        POLL
    }
}

/// When the loop wakes: when the frame waiting may be drawn (`draw_at`),
/// but never later than one poll, so the sources keep being drained.
pub fn wake_at(now: Instant, draw_at: Option<Instant>, poll: Duration) -> Instant {
    let next = now + poll;
    draw_at.map_or(next, |d| d.min(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_stops_when_the_terminal_does_and_can_be_turned_off() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert!(Pace::new(None).on);
        assert!(!Pace::new(Some("off")).on);
        let mut p = Pace::new(None);
        let mut out = Vec::new();
        p.prime(&mut out, t).unwrap();
        assert_eq!(out, b"\x1b[6n");
        p.asked(t);
        assert_eq!(p.note(Ok(ms(0)), t + ms(1)), Verdict::default());
        assert!(p.on);
        let s = p.summary().unwrap();
        assert!(s.contains("median") && !s.contains("stopped"), "{s}");
        // No answer: no more waiting.
        assert_eq!(p.note(Err(()), t + ms(2000)), Verdict::default());
        assert!(!p.on);
        assert!(p.summary().unwrap().contains("stopped answering"));
        // Off: nothing is asked.
        let mut out = Vec::new();
        let mut off = Pace::new(Some("off"));
        off.prime(&mut out, t).unwrap();
        assert!(out.is_empty());
        assert!(off.summary().is_none());
    }

    /// Frames at 30 a second to a terminal that gets a request `rtt` / 2
    /// after it was sent, takes `draw` for each frame, and whose answer
    /// takes as long back: the frames that went out in `secs`, the most
    /// that were in flight, and how often it was found behind.
    fn paced(rtt: u64, draw: u64, secs: u64) -> (usize, usize, usize) {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut now = t0;
        let mut p = Pace::new(None);
        // When each request's answer is back, in order.
        let mut answers: std::collections::VecDeque<Instant> = Default::default();
        let mut busy_until = t0;
        p.prime(&mut Vec::new(), now).unwrap();
        answers.push_back((now + ms(rtt / 2)).max(busy_until) + ms(rtt / 2));
        let (mut frames, mut behind) = (0, 0);
        while now < t0 + Duration::from_secs(secs) {
            // A frame is due 33 ms after the last one's turn came.
            let due = now + ms(33);
            p.asked(now);
            answers.push_back((now + ms(rtt / 2)).max(busy_until) + ms(rtt / 2));
            let ready = answers.pop_front().unwrap();
            let waited = ready.saturating_duration_since(now);
            now = now.max(ready);
            let v = p.note(Ok(waited), now);
            behind += usize::from(v.behind);
            if v.more {
                p.prime(&mut Vec::new(), now).unwrap();
                answers.push_back((now + ms(rtt / 2)).max(busy_until) + ms(rtt / 2));
            }
            // The frame goes out and the terminal draws it.
            frames += 1;
            busy_until = (now + ms(rtt / 2)).max(busy_until) + ms(draw);
            now = now.max(due);
        }
        (frames, p.window, behind)
    }

    #[test]
    fn a_links_delay_does_not_hold_frames_back() {
        // A fast link, a fast terminal: two in flight is plenty.
        let (frames, window, behind) = paced(2, 1, 10);
        assert!(
            frames >= 295 && window <= 2 && behind == 0,
            "{frames} {window} {behind}"
        );
        // 160 ms there and back: more frames in flight, still 30 a second.
        let (frames, window, behind) = paced(160, 1, 10);
        assert!(frames >= 270, "{frames} frames in 10 s");
        assert!((5..=WINDOW_MAX).contains(&window), "{window} in flight");
        assert_eq!(behind, 0);
        // And a long way off, 300 ms: the same.
        let (frames, window, behind) = paced(300, 1, 10);
        assert!(frames >= 240, "{frames} frames in 10 s");
        assert!(window <= WINDOW_MAX && behind == 0, "{window} {behind}");
    }

    #[test]
    fn a_slow_terminal_gets_fewer_frames_not_a_backlog() {
        // 200 ms to draw each frame: five a second is all it can take.
        let (frames, window, behind) = paced(2, 200, 10);
        assert!((45..=60).contains(&frames), "{frames} frames in 10 s");
        assert!(window <= 3, "{window} in flight");
        assert!(behind > 0, "and 3D drops to half resolution");
    }

    #[test]
    fn a_pacing_reply_that_leaks_in_as_keys_is_dropped() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let key = |c: KeyCode| Event::Key(KeyEvent::new(c, KeyModifiers::NONE));
        let typed = |t: &str| t.chars().map(|c| key(KeyCode::Char(c))).collect::<Vec<_>>();
        // "3" typed, then a reply split after its Esc, then "q".
        let mut evs = vec![key(KeyCode::Char('3')), key(KeyCode::Esc)];
        evs.extend(typed("[45;1R"));
        evs.push(key(KeyCode::Char('q')));
        assert_eq!(drop_leaked_replies(&mut evs), 1);
        assert_eq!(evs, vec![key(KeyCode::Char('3')), key(KeyCode::Char('q'))]);
        // Two in a row; a real Esc and real typing are left alone.
        let mut evs = vec![key(KeyCode::Esc)];
        evs.extend(typed("[1;1R"));
        evs.push(key(KeyCode::Esc));
        evs.extend(typed("[120;300R"));
        evs.push(key(KeyCode::Esc));
        evs.extend(typed("[12;R5"));
        assert_eq!(drop_leaked_replies(&mut evs), 2);
        let mut left = vec![key(KeyCode::Esc)];
        left.extend(typed("[12;R5"));
        assert_eq!(evs, left);
        let mut evs = vec![key(KeyCode::Esc), key(KeyCode::Char('['))];
        assert_eq!(drop_leaked_replies(&mut evs), 0);
        assert_eq!(evs.len(), 2);
    }

    #[test]
    fn the_frame_cap_only_slows_frames_down() {
        let ms = Duration::from_millis;
        let per = |pictures, fps| Period::new(pictures, fps).get();
        assert_eq!(per(true, None), ms(16));
        assert_eq!(per(false, None), ms(50));
        assert_eq!(per(false, Some("10")), ms(100));
        assert_eq!(per(true, Some("5")), ms(200));
        let thirty = Duration::from_secs_f64(1.0 / 30.0);
        assert_eq!(per(true, Some("30")), thirty);
        assert_eq!(per(true, Some("60")), Duration::from_secs_f64(1.0 / 60.0));
        // A cap above the tier's own rate changes nothing; nonsense too.
        assert_eq!(per(false, Some("60")), ms(50));
        assert_eq!(per(false, Some("fast")), ms(50));
        assert_eq!(per(false, Some("0")), ms(50));
        assert_eq!(per(false, Some("0.01")), Duration::from_secs(1));
        // Cheap frames never undercut the cap.
        let mut p = Period::new(true, Some("30"));
        p.note(ms(2), false, Instant::now() + Duration::from_secs(5));
        assert_eq!(p.get(), thirty);
    }

    #[test]
    fn a_heavy_text_frame_waits_and_a_light_one_does_not() {
        // A time plot's few hundred bytes: under the 50 ms frame period.
        assert!(text_wait(600, 48.0) < Duration::from_millis(50));
        // A heat map's 17 KiB: about a third of a second.
        let w = text_wait(17 * 1024, 48.0);
        assert!(
            w > Duration::from_millis(300) && w < Duration::from_millis(400),
            "{w:?}"
        );
        // Never more than a second; no budget, no wait.
        assert_eq!(text_wait(10_000_000, 48.0), Duration::from_secs(1));
        assert_eq!(text_wait(10_000_000, 0.0), Duration::ZERO);
    }

    #[test]
    fn a_held_frame_still_wakes_the_loop_to_drain_the_sources() {
        // Issue #27: a 0.6 s text hold kept every source unread.
        let t = Instant::now();
        let ms = Duration::from_millis;
        let poll = poll_for(ms(0));
        assert!(poll <= ms(20), "{poll:?}");
        assert_eq!(wake_at(t, Some(t + ms(600)), poll), t + poll);
        // A frame due sooner than the poll wakes for the frame.
        assert_eq!(wake_at(t, Some(t + ms(3)), poll), t + ms(3));
        // Nothing to draw: the poll.
        assert_eq!(wake_at(t, None, poll), t + poll);
    }

    #[test]
    fn a_quiet_screen_wakes_less_often() {
        // Issue #50: 200 wakes a second with nothing changing.
        let ms = Duration::from_millis;
        assert!(poll_for(ms(0)) <= ms(20));
        assert!(poll_for(ms(999)) <= ms(20));
        assert!(poll_for(ms(1000)) >= ms(50));
    }

    #[test]
    fn frame_times_are_kept_for_a_bounded_number_of_frames() {
        // Issue #51: one f32 per frame for the whole session.
        let mut r = Recent::default();
        for k in 0..RECENT + 10 {
            r.push(k as f32);
        }
        assert_eq!(r.total(), (RECENT + 10) as u64);
        let v = r.sorted();
        assert_eq!(v.len(), RECENT);
        assert_eq!(v[0], 10.0, "the oldest went first");
    }

    #[test]
    fn the_exit_summary_reads_well() {
        let mut s = FrameStats::new();
        for ms in [10, 20, 30, 40, 50] {
            s.record(Duration::from_millis(ms));
        }
        let line = s.summary(2.0, 3 * 1048576, 1048576);
        assert!(line.starts_with("5 frames in 2.0 s (2.5/s)"), "{line}");
        assert!(line.contains("median 30.0 ms, 95% 50.0 ms"), "{line}");
        assert!(
            line.contains("3.0 MiB written (1536 KiB/s), images 1.0 MiB"),
            "{line}"
        );
    }

    #[test]
    fn pictures_get_sixty_frames_a_second_while_frames_are_cheap() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut p = Period::new(true, None);
        assert_eq!(p.get(), ms(16));
        p.note(ms(4), false, t0);
        assert_eq!(p.get(), ms(16));
        // A frame that costs more than FAST_COST: thirty a second.
        p.note(ms(14), false, t0);
        assert_eq!(p.get(), ms(33));
        // Back to sixty only after CALM of cheap frames.
        p.note(ms(4), false, t0 + ms(500));
        p.note(ms(4), false, t0 + ms(1100));
        assert_eq!(p.get(), ms(33));
        p.note(ms(4), false, t0 + ms(1600));
        assert_eq!(p.get(), ms(16));
        // A terminal that is behind: thirty, however cheap the frame.
        p.note(ms(3), true, t0 + ms(1700));
        assert_eq!(p.get(), ms(33));
        // A costly frame restarts the calm.
        p.note(ms(3), false, t0 + ms(1800));
        p.note(ms(20), false, t0 + ms(2500));
        p.note(ms(3), false, t0 + ms(2900));
        assert_eq!(p.get(), ms(33));
    }

    #[test]
    fn text_stays_at_twenty_frames_a_second() {
        let mut p = Period::new(false, None);
        assert_eq!(p.get(), Duration::from_millis(50));
        p.note(
            Duration::from_millis(1),
            false,
            Instant::now() + Duration::from_secs(5),
        );
        assert_eq!(p.get(), Duration::from_millis(50));
    }
}
