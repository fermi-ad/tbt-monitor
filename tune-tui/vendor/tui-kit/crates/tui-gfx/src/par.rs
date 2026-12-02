//! Worker threads for drawing and compressing pictures. Jobs are handed
//! out to scoped threads (the caller's among them), so they may borrow.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// The most threads a frame is spread over.
pub const MAX_THREADS: usize = 8;

/// `PLOT_TUI_THREADS` as a thread count: 1 to [`MAX_THREADS`].
pub fn parse_threads(v: Option<&str>) -> Option<usize> {
    let n: usize = v?.trim().parse().ok()?;
    (n >= 1).then(|| n.min(MAX_THREADS))
}

/// Threads a frame may use: `PLOT_TUI_THREADS`, else the cores this
/// process may run on, [`MAX_THREADS`] at most. 1 keeps everything on the
/// main thread.
pub fn threads() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        parse_threads(std::env::var("PLOT_TUI_THREADS").ok().as_deref()).unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get())
                .min(MAX_THREADS)
        })
    })
}

/// `f(0..jobs)` over [`threads`] threads, results in job order.
pub fn map<T: Send>(jobs: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    #[cfg(any(test, feature = "testing"))]
    if let Some(n) = TEST_THREADS.with(|n| n.get()) {
        return map_n(n, jobs, f);
    }
    map_n(threads(), jobs, f)
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    /// A test's own thread count (workers take it through `gfx::Ctx`).
    pub(crate) static TEST_THREADS: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

/// Run this test thread's [`map`]s over `n` threads.
#[cfg(any(test, feature = "testing"))]
pub fn set_test_threads(n: usize) {
    TEST_THREADS.with(|t| t.set(Some(n)));
}

/// `f(0..jobs)` over `n` threads at most, results in job order.
pub fn map_n<T: Send>(n: usize, jobs: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let n = n.min(jobs);
    if n <= 1 {
        return (0..jobs).map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let ctx = super::Ctx::here();
    let work = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= jobs {
                return done;
            }
            done.push((i, f(i)));
        }
    };
    let mut all: Vec<(usize, T)> = std::thread::scope(|s| {
        let hs: Vec<_> = (1..n)
            .map(|_| {
                s.spawn(|| {
                    ctx.enter();
                    work()
                })
            })
            .collect();
        let mut all = work();
        for h in hs {
            match h.join() {
                Ok(v) => all.extend(v),
                Err(e) => std::panic::resume_unwind(e),
            }
        }
        all
    });
    all.sort_by_key(|e| e.0);
    all.into_iter().map(|e| e.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_come_back_in_job_order_from_several_threads() {
        let ids = std::sync::Mutex::new(std::collections::HashSet::new());
        let out = map_n(4, 64, |i| {
            ids.lock().unwrap().insert(std::thread::current().id());
            std::thread::sleep(std::time::Duration::from_millis(1));
            i * 2
        });
        assert_eq!(out, (0..64).map(|i| i * 2).collect::<Vec<_>>());
        assert!(ids.lock().unwrap().len() > 1, "more than one thread worked");
        // One thread, or one job: the caller does it all.
        let me = std::thread::current().id();
        assert!(map_n(1, 5, |_| std::thread::current().id())
            .iter()
            .all(|t| *t == me));
        assert_eq!(map_n(8, 0, |i| i), Vec::<usize>::new());
    }

    #[test]
    fn workers_see_the_callers_mode() {
        let _g = crate::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::set_mode(crate::Mode::Kitty, Some((10, 20)));
        assert!(map_n(4, 16, |_| {
            std::thread::sleep(std::time::Duration::from_millis(1));
            crate::kitty()
        })
        .iter()
        .all(|k| *k));
        crate::set_mode(crate::Mode::Text, None);
    }

    #[test]
    fn the_thread_count_is_read_from_the_setting() {
        assert_eq!(parse_threads(Some("3")), Some(3));
        assert_eq!(parse_threads(Some("64")), Some(MAX_THREADS));
        assert_eq!(parse_threads(Some("0")), None);
        assert_eq!(parse_threads(Some("many")), None);
        assert_eq!(parse_threads(None), None);
    }
}
