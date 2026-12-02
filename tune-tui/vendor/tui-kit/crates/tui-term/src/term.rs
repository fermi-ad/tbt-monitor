//! Terminal init/restore with a panic hook that always restores the terminal
//! (bracketed paste on, so a pasted DRF arrives whole).

use anyhow::Result;
use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io::{self, Stdout};

pub type Term = Terminal<CrosstermBackend<Counted>>;

/// Bytes written to the terminal since the start (the exit summary).
pub static WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Stdout, counting what goes through it.
pub struct Counted(Stdout);

impl io::Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.0.write(buf)?;
        WRITTEN.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub fn init() -> Result<Term> {
    install_panic_hook();
    save_tty(libc::STDIN_FILENO);
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    // Bracketed paste: a pasted text arrives as one paste event, so an Enter
    // inside it does not commit the entry line.
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    Ok(Terminal::new(CrosstermBackend::new(Counted(stdout)))?)
}

/// Every step is tried even when one fails (after a hangup the terminal
/// may be gone); the first error is returned.
pub fn restore() -> Result<()> {
    let mut stdout = io::stdout();
    let _ = tui_gfx::clear_all(&mut stdout);
    let _ = tui_gfx::restore_bg(&mut stdout);
    // Pixel mouse and synchronized output off (harmless where never on).
    {
        use std::io::Write;
        let _ = write!(stdout, "\x1b[?1016l\x1b[?2026l");
    }
    let written = execute!(
        stdout,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        DisableMouseCapture,
        Show
    );
    let raw = disable_raw_mode();
    written?;
    raw?;
    Ok(())
}

/// Everything [`init`] and the graphics turn on, undone, as raw escape
/// sequences for the signal handler: one `write(2)`, nothing that
/// allocates. Mouse reporting off before leaving the screen, since that is
/// the mode that corrupts the shell if anything after it fails.
const SIGNAL_RESTORE: &[u8] = concat!(
    "\x1b[?1016l",             // pixel mouse reports off
    "\x1b[?2026l",             // synchronized output off
    "\x1b_Ga=d,d=A,q=2\x1b\\", // every kitty image deleted (ignored elsewhere)
    "\x1b]111\x1b\\",          // the terminal's own background back
    "\x1b[?2004l",             // bracketed paste off
    "\x1b[?1006l",             // SGR extended mouse reporting off
    "\x1b[?1015l",             // urxvt mouse reporting off
    "\x1b[?1003l",             // any-motion tracking off
    "\x1b[?1002l",             // button-event tracking off
    "\x1b[?1000l",             // normal mouse tracking off
    "\x1b[?1049l",             // leave the alternate screen
    "\x1b[?25h",               // show the cursor
)
.as_bytes();

/// SIGINT/SIGTERM/SIGHUP: put the terminal back, then die with the
/// conventional status. Only `write`, `tcgetattr`/`tcsetattr` and `_exit`,
/// all async-signal-safe.
extern "C" fn on_signal(sig: libc::c_int) {
    // SAFETY: async-signal-safe calls only, on a static buffer and a local.
    unsafe {
        libc::write(
            libc::STDOUT_FILENO,
            SIGNAL_RESTORE.as_ptr().cast(),
            SIGNAL_RESTORE.len(),
        );
        hand_back_tty(libc::STDIN_FILENO, COOKED.get());
        libc::_exit(128 + sig);
    }
}

/// The terminal's line settings before [`init`] made it raw, for the
/// signal handler (a `OnceLock` read is a plain atomic load).
static COOKED: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

fn save_tty(fd: libc::c_int) {
    // SAFETY: tcgetattr into a local.
    unsafe {
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut tio) == 0 {
            let _ = COOKED.set(tio);
        }
    }
}

/// The terminal's line settings back (async-signal-safe): the ones saved
/// before raw mode, else at least lines, echo and signals.
fn hand_back_tty(fd: libc::c_int, saved: Option<&libc::termios>) {
    // SAFETY: tcgetattr/tcsetattr on a local or the saved copy.
    unsafe {
        if let Some(tio) = saved {
            libc::tcsetattr(fd, libc::TCSANOW, tio);
            return;
        }
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut tio) == 0 {
            tio.c_lflag |= libc::ICANON | libc::ECHO | libc::ISIG;
            libc::tcsetattr(fd, libc::TCSANOW, &tio);
        }
    }
}

/// Hand the terminal back on SIGINT, SIGTERM and SIGHUP and exit at once
/// (from ldd-hub-tui). Ctrl-C on `docker run -it` reaches the TUI as PID 1,
/// whose default ends it without unwinding: neither [`restore`] nor the
/// panic hook runs, and the shell is left in raw mode with mouse reports.
/// For a program with no graceful signal path of its own (plot-tui has
/// one, through `signal_hook` flags, and does not call this).
pub fn exit_on_signals() {
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: installs a handler that makes only async-signal-safe calls.
        unsafe {
            libc::signal(sig, on_signal as *const () as libc::sighandler_t);
        }
    }
}

fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore();
        original(info);
    }));
}

/// What the startup probe sends: the kitty graphics query, XTVERSION,
/// DA2, DECRQM for synchronized output (2026) and pixel mouse (1016), the
/// background (OSC 11), the cell and window size in pixels, then DA1,
/// which every terminal answers, so the wait ends as soon as it has.
pub fn probe_query() -> String {
    format!(
        "{}\x1b[>q\x1b[>c\x1b[?2026$p\x1b[?1016$p\x1b]11;?\x1b\\\x1b[16t\x1b[14t\x1b[c",
        tui_gfx::kitty::QUERY
    )
}

/// Ask the terminal (in raw mode, before anything reads keys) what it can
/// do: pictures, colors, synchronized output, pixel mouse, its background
/// and cell size. `PLOT_TUI_GRAPHICS=kitty|text|old`, `PLOT_TUI_COLORS`
/// and `PLOT_TUI_BRAILLE=off` override what it says (fonts can't be
/// asked); under tmux the answer is text unless forced.
pub fn probe_graphics() -> (tui_gfx::Mode, Option<(u32, u32)>, tui_gfx::tier::Caps) {
    use std::io::{IsTerminal, Write};
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let ioctl = crossterm::terminal::window_size().ok().and_then(|w| {
        (w.width > 0 && w.height > 0 && w.columns > 0 && w.rows > 0).then(|| {
            (
                u32::from(w.width) / u32::from(w.columns),
                u32::from(w.height) / u32::from(w.rows),
            )
        })
    });
    let env: Vec<(String, String)> = std::env::vars().collect();
    let reply = if io::stdin().is_terminal() && io::stdout().is_terminal() {
        let mut out = io::stdout();
        let _ = write!(out, "{}", probe_query());
        let _ = out.flush();
        read_reply(read_stdin, std::time::Duration::from_millis(700))
    } else {
        Vec::new()
    };
    decide(&reply, &env, (cols, rows), ioctl)
}

/// What the probe's `reply` means: the mode, the cell size (the terminal's,
/// else the kernel's `ioctl`) and the capabilities. Pixel mouse needs a cell
/// size the terminal said (`CSI 16 t`, or `CSI 14 t` over the cells): inside
/// a container the kernel's pixel sizes are stale or garbage, and a wrong
/// cell size would put every pixel click in the wrong cell (bpm-hub-tui
/// b82da3e). The kernel's still sizes pictures.
pub fn decide(
    reply: &[u8],
    env: &[(String, String)],
    (cols, rows): (u16, u16),
    ioctl: Option<(u32, u32)>,
) -> (tui_gfx::Mode, Option<(u32, u32)>, tui_gfx::tier::Caps) {
    use tui_gfx::{kitty, tier, Mode};
    let mut caps = tier::from_replies(reply, env);
    let (_, cell) = kitty::parse_replies(reply, cols, rows);
    caps.pixel_mouse &= cell.is_some();
    let mode = if caps.images { Mode::Kitty } else { Mode::Text };
    (mode, cell.or(ioctl), caps)
}

/// How long the input has to stay quiet before a [`drain`] ends.
pub const DRAIN_QUIET: std::time::Duration = std::time::Duration::from_millis(30);
/// The longest a [`drain`] goes on (a held key, a flood).
pub const DRAIN_MAX: std::time::Duration = std::time::Duration::from_millis(150);

/// Read and drop input until it has been quiet for `quiet` (or `max` has
/// passed): answers that came after the wait for them ended (an OSC 11 or
/// `CSI 16 t` behind a slow link), which crossterm would otherwise read as
/// keys (Alt+]…). `read` fills a buffer within a wait and says how many
/// bytes, 0 for none. The bytes dropped. From bpm-hub-tui 99cd50b.
pub fn drain(
    mut read: impl FnMut(&mut [u8], std::time::Duration) -> usize,
    quiet: std::time::Duration,
    max: std::time::Duration,
) -> usize {
    let end = std::time::Instant::now() + max;
    let mut buf = [0u8; 512];
    let mut n = 0;
    loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let k = read(&mut buf, quiet.min(left));
        if k == 0 {
            break;
        }
        n += k;
    }
    n
}

/// Run `body` inside synchronized output (mode 2026) when `on`: `?2026h`
/// before it and `?2026l` after it on every path, a failing body too, so a
/// frame that errors never leaves the terminal holding its screen. `out`
/// gives the terminal's writer from `x`. The body's error comes first; a
/// failure to write `?2026l` is returned only when the body succeeded (a
/// panic is covered by [`restore`] in the panic hook). From bpm-hub-tui
/// 99cd50b.
pub fn synced<X, T, E: From<io::Error>>(
    on: bool,
    x: &mut X,
    out: fn(&mut X) -> &mut dyn io::Write,
    body: impl FnOnce(&mut X) -> Result<T, E>,
) -> Result<T, E> {
    if on {
        out(x).write_all(b"\x1b[?2026h")?;
    }
    let r = body(x);
    if on {
        let w = out(x);
        let end = w.write_all(b"\x1b[?2026l").and_then(|_| w.flush());
        if r.is_ok() {
            end?;
        }
    }
    r
}

/// Up to `buf.len()` bytes of the terminal's input within `wait`; 0 for none.
fn read_stdin(buf: &mut [u8], wait: std::time::Duration) -> usize {
    let mut pfd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    let n = unsafe { libc::poll(&mut pfd, 1, wait.as_millis().min(1000) as i32) };
    if n <= 0 {
        return 0;
    }
    let k = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
    k.max(0) as usize
}

/// Cursor-position replies (`ESC [ row ; col R`) in `b`: the answers the
/// frame pacing waits for, when something else read them.
pub fn cpr_replies(b: &[u8]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while let Some(p) = b[i..].windows(2).position(|w| w == b"\x1b[") {
        let mut j = i + p + 2;
        let digits = |j: &mut usize| {
            let from = *j;
            while b.get(*j).is_some_and(u8::is_ascii_digit) {
                *j += 1;
            }
            *j > from
        };
        if digits(&mut j)
            && b.get(j) == Some(&b';')
            && {
                j += 1;
                digits(&mut j)
            }
            && b.get(j) == Some(&b'R')
        {
            n += 1;
        }
        i += p + 2;
    }
    n
}

/// Ask the terminal for a cell's size in pixels now (`CSI 16 t`, then DA1
/// to end the wait), reading its answer straight from the terminal. For
/// after a resize: inside a container the window size the kernel reports
/// carries pixel sizes that are stale or garbage, and the pixel mouse is
/// mapped to cells with this. Also the cursor-position replies that were
/// read along with it. Keys typed in those milliseconds are lost.
pub fn query_cell() -> (Option<(u32, u32)>, usize) {
    use std::io::{IsTerminal, Write};
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return (None, 0);
    }
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let mut out = io::stdout();
    let _ = write!(out, "\x1b[16t\x1b[c");
    let _ = out.flush();
    let reply = read_until_da1(std::time::Duration::from_millis(300));
    let (_, cell) = tui_gfx::kitty::parse_replies(&reply, cols, rows);
    (cell, cpr_replies(&reply))
}

/// The probe's answers: up to DA1 (or `wait`), then whatever comes after
/// is drained, not left to be read as keys (a slow link, or a terminal that
/// answers out of order, OSC 11 after DA1).
pub fn read_reply(
    mut read: impl FnMut(&mut [u8], std::time::Duration) -> usize,
    wait: std::time::Duration,
) -> Vec<u8> {
    let got = until_da1(&mut read, wait);
    drain(&mut read, DRAIN_QUIET, DRAIN_MAX);
    got
}

/// Bytes from the terminal until a DA1 reply (`ESC [ ? … c`) or `wait`.
fn read_until_da1(wait: std::time::Duration) -> Vec<u8> {
    until_da1(read_stdin, wait)
}

fn until_da1(
    mut read: impl FnMut(&mut [u8], std::time::Duration) -> usize,
    wait: std::time::Duration,
) -> Vec<u8> {
    let end = std::time::Instant::now() + wait;
    let mut got = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let k = read(&mut buf, left);
        if k == 0 {
            break;
        }
        got.extend_from_slice(&buf[..k]);
        if da1_done(&got) {
            break;
        }
    }
    got
}

fn da1_done(b: &[u8]) -> bool {
    let mut i = 0;
    while let Some(p) = b[i..].windows(3).position(|w| w == b"\x1b[?") {
        let start = i + p + 3;
        let tail = &b[start..];
        if let Some(end) = tail
            .iter()
            .position(|c| !(c.is_ascii_digit() || *c == b';'))
        {
            if tail[end] == b'c' {
                return true;
            }
        }
        i = start;
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_signal_path_puts_back_every_line_setting_raw_mode_cleared() {
        // raw mode is cfmakeraw: output processing (NL -> CRNL), CR -> NL on
        // input, flow control and more go too, not only ICANON/ECHO/ISIG
        let (mut m, mut s) = (0, 0);
        // SAFETY: openpty fills two descriptors; termios are locals.
        unsafe {
            assert_eq!(
                libc::openpty(
                    &mut m,
                    &mut s,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null()
                ),
                0
            );
            let mut cooked: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(s, &mut cooked), 0);
            assert_ne!(
                cooked.c_oflag & libc::OPOST,
                0,
                "a new pty processes output"
            );
            let mut raw = cooked;
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(s, libc::TCSANOW, &raw);
            super::hand_back_tty(s, Some(&cooked));
            let mut now: libc::termios = std::mem::zeroed();
            libc::tcgetattr(s, &mut now);
            assert_eq!(now.c_iflag, cooked.c_iflag, "input flags");
            assert_eq!(now.c_oflag, cooked.c_oflag, "output flags");
            assert_eq!(now.c_lflag, cooked.c_lflag, "local flags");
            libc::close(m);
            libc::close(s);
        }
    }

    #[test]
    fn the_signal_teardown_undoes_what_init_turns_on() {
        // From ldd-hub-tui: Ctrl-C on `docker run -it` ends the TUI (PID 1)
        // without unwinding, and the shell filled with mouse reports.
        let s = std::str::from_utf8(super::SIGNAL_RESTORE).unwrap();
        let at = |m: &str| s.find(m).unwrap_or_else(|| panic!("{m} missing"));
        assert!(
            at("?1016l") < at("?1000l"),
            "pixel mouse off before the mouse"
        );
        for m in [
            "?2026l", "_Ga=d", "?2004l", "]111", "?1006l", "?1049l", "?25h",
        ] {
            at(m);
        }
        assert!(
            at("?1000l") < at("?1049l"),
            "mouse off before leaving the screen"
        );
    }

    use std::time::{Duration, Instant};

    fn env() -> Vec<(String, String)> {
        vec![("TERM".to_string(), "xterm-ghostty".to_string())]
    }

    #[test]
    fn pixel_mouse_needs_a_cell_size_the_terminal_said() {
        // Pictures and 1016, no size answer: the kernel's cell size sizes the
        // pictures, and pixel mouse stays off (in a container the kernel's
        // pixel sizes are stale or garbage; from bpm-hub-tui b82da3e).
        let r = b"\x1b[?1016;2$y\x1b_Gi=31;OK\x1b\\\x1b[?62c";
        let (mode, cell, caps) = super::decide(r, &env(), (80, 24), Some((9, 18)));
        assert_eq!(mode, tui_gfx::Mode::Kitty);
        assert_eq!(cell, Some((9, 18)));
        assert!(!caps.pixel_mouse, "{caps:?}");
        // The terminal said (CSI 16 t): pixel mouse on, its size kept.
        let r = b"\x1b[?1016;2$y\x1b_Gi=31;OK\x1b\\\x1b[6;21;10t\x1b[?62c";
        let (_, cell, caps) = super::decide(r, &env(), (80, 24), Some((9, 18)));
        assert!(caps.pixel_mouse);
        assert_eq!(cell, Some((10, 21)));
        // CSI 14 t over the window's cells is the terminal's answer too.
        let r = b"\x1b[?1016;2$y\x1b_Gi=31;OK\x1b\\\x1b[4;840;1600t\x1b[?62c";
        let (_, cell, caps) = super::decide(r, &env(), (160, 40), Some((9, 18)));
        assert!(caps.pixel_mouse);
        assert_eq!(cell, Some((10, 21)));
        // No pictures: never pixel mouse, whatever the sizes.
        let r = b"\x1b[?1016;2$y\x1b[6;21;10t\x1b[?62c";
        let (mode, _, caps) = super::decide(r, &env(), (80, 24), Some((9, 18)));
        assert_eq!(mode, tui_gfx::Mode::Text);
        assert!(!caps.pixel_mouse);
    }

    #[test]
    fn late_replies_are_dropped_until_the_input_is_quiet() {
        // Answers after the wait ended (an OSC 11 behind a slow link) would
        // otherwise be read as keys (from bpm-hub-tui 99cd50b).
        let mut chunks = vec![
            b"\x1b]11;rgb:0e0e/1010/1414\x1b\\".to_vec(),
            b"\x1b[6;21;10t".to_vec(),
        ];
        chunks.reverse();
        let n = super::drain(
            |buf: &mut [u8], _wait: Duration| match chunks.pop() {
                Some(c) => {
                    buf[..c.len()].copy_from_slice(&c);
                    c.len()
                }
                None => 0,
            },
            Duration::from_millis(30),
            Duration::from_millis(150),
        );
        assert_eq!(n, 25 + 10);
        // A source that never goes quiet (a held key) ends at the limit.
        let t = Instant::now();
        let n = super::drain(
            |buf: &mut [u8], _wait: Duration| {
                std::thread::sleep(Duration::from_millis(5));
                buf[0] = b'x';
                1
            },
            Duration::from_millis(30),
            Duration::from_millis(100),
        );
        assert!(
            n > 0 && t.elapsed() < Duration::from_millis(300),
            "{n} {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn a_reply_after_da1_is_drained_not_left_as_keys() {
        // A terminal that answered out of order: OSC 11 after DA1 (from
        // bpm-hub-tui's the_probe_drains_after_da1).
        let mut chunks = vec![b"\x1b]11;rgb:00/00/00\x07".to_vec(), b"\x1b[?62c".to_vec()];
        let reply = super::read_reply(
            |buf: &mut [u8], _wait: Duration| match chunks.pop() {
                Some(c) => {
                    buf[..c.len()].copy_from_slice(&c);
                    c.len()
                }
                None => 0,
            },
            Duration::from_millis(700),
        );
        assert_eq!(reply, b"\x1b[?62c");
        assert!(chunks.is_empty(), "left on the input: {chunks:?}");
    }

    #[test]
    fn synced_output_is_balanced_on_every_path() {
        use std::io::{self, Write};
        // From bpm-hub-tui 99cd50b.
        fn id(v: &mut Vec<u8>) -> &mut dyn Write {
            v
        }
        let mut out = Vec::new();
        let r: io::Result<u8> = super::synced(true, &mut out, id, |v| {
            v.extend_from_slice(b"frame");
            Ok(7)
        });
        assert_eq!(r.unwrap(), 7);
        assert_eq!(out, b"\x1b[?2026hframe\x1b[?2026l");
        // The body fails half way: the mode is still turned off, and the
        // body's error is what comes back.
        let mut out = Vec::new();
        let r: io::Result<()> = super::synced(true, &mut out, id, |v| {
            v.extend_from_slice(b"half");
            Err(io::Error::other("render failed"))
        });
        assert_eq!(r.unwrap_err().to_string(), "render failed");
        assert_eq!(out, b"\x1b[?2026hhalf\x1b[?2026l");
        // Without the mode: nothing added.
        let mut out = Vec::new();
        let _: io::Result<()> = super::synced(false, &mut out, id, |v| {
            v.extend_from_slice(b"x");
            Ok(())
        });
        assert_eq!(out, b"x");
    }

    #[test]
    fn mouse_capture_turns_on_any_motion_reports() {
        // Hover needs every motion, not only drags (from param-page-tui).
        let mut s = String::new();
        crossterm::Command::write_ansi(&super::EnableMouseCapture, &mut s).unwrap();
        assert!(s.contains("\x1b[?1003h"), "{s:?}");
    }

    #[test]
    fn the_probe_asks_for_everything_and_ends_on_da1() {
        let q = super::probe_query();
        for part in [
            "\x1b_Gi=31",
            "\x1b[>q",
            "\x1b[>c",
            "\x1b[?2026$p",
            "\x1b[?1016$p",
            "\x1b]11;?",
            "\x1b[16t",
        ] {
            assert!(q.contains(part), "{part:?} in {q:?}");
        }
        assert!(q.ends_with("\x1b[c"));
    }

    #[test]
    fn cursor_position_replies_are_counted_among_other_bytes() {
        assert_eq!(super::cpr_replies(b"\x1b[12;40R"), 1);
        // With a cell-size reply, a DA1 reply and a mouse report around.
        let mixed = b"\x1b[6;22;11t\x1b[3;1R\x1b[<35;120;44M\x1b[?62;22c\x1b[45;1R";
        assert_eq!(super::cpr_replies(mixed), 2);
        // Not replies: a mouse report, a lone bracket, a cut one.
        assert_eq!(super::cpr_replies(b"\x1b[<0;5;5M\x1b[\x1b[12;4"), 0);
        assert_eq!(super::cpr_replies(b""), 0);
    }

    #[test]
    fn da1_ends_the_wait() {
        assert!(super::da1_done(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c"));
        assert!(!super::da1_done(b"\x1b[?62;22"));
        assert!(!super::da1_done(b"\x1b[6;20;10t"));
    }
}
