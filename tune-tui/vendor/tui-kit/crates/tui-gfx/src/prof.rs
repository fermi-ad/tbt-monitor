//! Where a frame's time goes: named spans, summed while profiling is on
//! (`PLOT_TUI_STATS=1`, the benchmark). Off, a span costs one atomic load.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static SUMS: Mutex<Vec<(&'static str, f64, u64)>> = Mutex::new(Vec::new());
static TALLY: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

pub fn enable(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Times from here to its drop, under `name`.
pub struct Span(Option<(&'static str, Instant)>);

pub fn span(name: &'static str) -> Span {
    Span(ON.load(Ordering::Relaxed).then(|| (name, Instant::now())))
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some((name, t)) = self.0.take() {
            let ms = t.elapsed().as_secs_f64() * 1e3;
            let mut s = SUMS.lock().unwrap_or_else(|e| e.into_inner());
            match s.iter_mut().find(|e| e.0 == name) {
                Some(e) => {
                    e.1 += ms;
                    e.2 += 1;
                }
                None => s.push((name, ms, 1)),
            }
        }
    }
}

static LIVE: Mutex<String> = Mutex::new(String::new());

/// How the program is doing right now (frames a second, bytes, the
/// terminal's answers), put here by the main loop about once a second for
/// the screen to show (key `i`).
pub fn set_live(text: String) {
    *LIVE.lock().unwrap_or_else(|e| e.into_inner()) = text;
    LIVE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

static LIVE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times [`set_live`] has been called: a new number is a new
/// line to show.
pub fn live_gen() -> u64 {
    LIVE_GEN.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn live() -> String {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

static SCENE: Mutex<String> = Mutex::new(String::new());

/// What is on the screen (the view, the traces, the size), put here by
/// the screen as it draws, for the performance log.
pub fn set_scene(text: String) {
    let mut s = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    if *s != text {
        *s = text;
    }
}

pub fn scene() -> String {
    SCENE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// One more of `what` (arrays a trace received, say), while profiling.
pub fn tally(what: &str) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let mut t = TALLY.lock().unwrap_or_else(|e| e.into_inner());
    match t.iter_mut().find(|e| e.0 == what) {
        Some(e) => e.1 += 1,
        None => t.push((what.to_string(), 1)),
    }
}

/// The tallies since the last take, as `name 12 · other 3`.
pub fn tallies() -> String {
    std::mem::take(&mut *TALLY.lock().unwrap_or_else(|e| e.into_inner()))
        .iter()
        .map(|(n, k)| format!("{n} {k}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// (name, total ms, times entered) since the last take, in first-seen
/// order.
pub fn take() -> Vec<(&'static str, f64, u64)> {
    std::mem::take(&mut *SUMS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The spans as one line, each as milliseconds per frame over `frames`.
pub fn line(spans: &[(&'static str, f64, u64)], frames: usize) -> String {
    let n = frames.max(1) as f64;
    spans
        .iter()
        .map(|(name, ms, _)| format!("{name} {:.1}", ms / n))
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_sum_only_while_on() {
        // Its own names: other tests' spans may land here too.
        drop(span("prof-test-off"));
        enable(true);
        for _ in 0..3 {
            let _s = span("prof-test-on");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        enable(false);
        let got = take();
        assert!(!got.iter().any(|e| e.0 == "prof-test-off"));
        let on = got.iter().find(|e| e.0 == "prof-test-on").unwrap();
        assert_eq!(on.2, 3);
        assert!(on.1 >= 6.0, "{}", on.1);
        assert_eq!(line(&[("a", 10.0, 5), ("b", 1.0, 1)], 5), "a 2.0 · b 0.2");
        // Tallies count only while on, too.
        tally("prof-test-tally-off");
        enable(true);
        tally("prof-test-tally");
        tally("prof-test-tally");
        enable(false);
        let t = tallies();
        assert!(
            t.contains("prof-test-tally 2") && !t.contains("tally-off"),
            "{t}"
        );
    }
}
