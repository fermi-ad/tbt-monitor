//! Process-wide stderr capture: everything any library writes to fd 2 —
//! pvxs C++ log/error output, EPICS warnings, Rust `tracing` — lands in an
//! in-memory feed instead of tearing up the raw-mode alternate screen.
//!
//! `install()` replaces fd 2 with a pipe and spawns a reader thread that
//! collects lines into the returned [`ErrorFeed`]; the app renders the
//! newest line as a one-row bar at the bottom of the TUI. `restore_stderr()`
//! puts the original fd 2 back (call it after the terminal is restored, and
//! from panic hooks, so real crash output reaches the console again).
//!
//! From bpm-hub-tui (0c7a86a).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

/// Retained line cap — old lines fall off the front.
const MAX_LINES: usize = 200;

/// The original fd 2, saved by `install()` (-1 = not installed).
static SAVED_STDERR: AtomicI32 = AtomicI32::new(-1);

#[derive(Default)]
struct FeedInner {
    lines: VecDeque<String>,
    total: usize,
}

impl FeedInner {
    fn push(&mut self, line: String) {
        if line.trim().is_empty() {
            return;
        }
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.total += 1;
    }
}

/// Cheap-clone handle to the captured-stderr line feed.
#[derive(Clone, Default)]
pub struct ErrorFeed {
    inner: Arc<Mutex<FeedInner>>,
}

impl ErrorFeed {
    /// Newest captured line, if any.
    pub fn latest(&self) -> Option<String> {
        self.inner.lock().ok()?.lines.back().cloned()
    }

    /// Total lines captured since install (including dropped ones).
    pub fn count(&self) -> usize {
        self.inner.lock().map(|i| i.total).unwrap_or(0)
    }

    /// Dismiss everything (the bottom bar disappears until the next line).
    pub fn clear(&self) {
        if let Ok(mut i) = self.inner.lock() {
            i.lines.clear();
            i.total = 0;
        }
    }

    #[doc(hidden)]
    pub fn push_for_test(&self, line: &str) {
        if let Ok(mut i) = self.inner.lock() {
            i.push(line.to_string());
        }
    }
}

/// Redirect fd 2 into the feed. Call ONCE, before anything that may write
/// to stderr (logging init, PVA contexts). Returns the feed; on any OS
/// failure the redirect is skipped and an empty feed is returned (stderr
/// then behaves as before).
pub fn install() -> ErrorFeed {
    let feed = ErrorFeed::default();
    unsafe {
        let mut fds = [0i32; 2];
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return feed;
        }
        let (read_fd, write_fd) = (fds[0], fds[1]);
        let saved = libc::dup(2);
        if saved < 0 || libc::dup2(write_fd, 2) < 0 {
            libc::close(read_fd);
            libc::close(write_fd);
            return feed;
        }
        libc::close(write_fd); // fd 2 IS the pipe's write end now
        SAVED_STDERR.store(saved, Ordering::SeqCst);

        let inner = feed.inner.clone();
        std::thread::Builder::new()
            .name("stderr-capture".into())
            .spawn(move || {
                use std::os::unix::io::FromRawFd;
                pump(std::fs::File::from_raw_fd(read_fd), &inner);
                // EOF: every write end (fd 2 included) was closed/replaced.
            })
            .ok();
    }
    feed
}

/// Lines from `r` into the feed until EOF or a read error. A line that is
/// not UTF-8 is kept lossily: stopping would leave fd 2 on a pipe nobody
/// reads, and every later write to it failing.
fn pump(r: impl std::io::Read, inner: &Mutex<FeedInner>) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\n', '\r']).to_string();
                if let Ok(mut i) = inner.lock() {
                    i.push(line);
                }
            }
        }
    }
}

/// Put the original fd 2 back (idempotent). After this, new stderr writes
/// reach the console again; the reader thread drains what's left and exits.
pub fn restore_stderr() {
    let saved = SAVED_STDERR.swap(-1, Ordering::SeqCst);
    if saved >= 0 {
        unsafe {
            libc::dup2(saved, 2);
            libc::close(saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_caps_and_counts() {
        let feed = ErrorFeed::default();
        assert!(feed.latest().is_none());
        for i in 0..(MAX_LINES + 10) {
            feed.push_for_test(&format!("line {i}"));
        }
        assert_eq!(feed.count(), MAX_LINES + 10);
        assert_eq!(feed.latest().as_deref(), Some("line 209"));
        assert_eq!(feed.inner.lock().unwrap().lines.len(), MAX_LINES);
    }

    #[test]
    fn a_line_that_is_not_utf8_does_not_stop_the_feed() {
        // One bad byte used to end the reader: fd 2 then pointed at a pipe
        // nobody read, and the bar never changed again.
        let feed = ErrorFeed::default();
        pump(&b"first\n\xff\xfe bad\nafter\n"[..], &feed.inner);
        assert_eq!(feed.count(), 3);
        assert_eq!(feed.latest().as_deref(), Some("after"));
        let lines = feed.inner.lock().unwrap().lines.clone();
        assert!(lines[1].ends_with(" bad"), "{lines:?}");
    }

    #[test]
    fn blank_lines_are_dropped_and_clear_resets() {
        let feed = ErrorFeed::default();
        feed.push_for_test("   ");
        assert_eq!(feed.count(), 0);
        feed.push_for_test("boom");
        assert_eq!(feed.count(), 1);
        feed.clear();
        assert!(feed.latest().is_none());
        assert_eq!(feed.count(), 0);
    }
}
