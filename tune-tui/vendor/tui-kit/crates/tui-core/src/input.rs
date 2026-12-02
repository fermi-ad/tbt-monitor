//! Rejoins mouse reports that crossterm split into keys.
//!
//! crossterm 0.28 reads whatever bytes are waiting. When a read ends right
//! after the ESC of a mouse report, which happens over SSH and through
//! `docker`/`podman` attach while the mouse moves, it returns the Esc key and
//! then the rest of the report (`[<35;60;20M`) as typed characters. On a
//! chassis screen Esc leaves for the fleet, `0` resets a zoom, and a text
//! box gets the characters typed into it. `EscJoin` holds a lone Esc for up
//! to [`ESC_WAIT`]; if the keys after it spell a mouse report it emits that
//! report, otherwise it lets the keys through unchanged.
//!
//! A bracketed paste split the same way (`ESC`, then `[200~` and the text as
//! keys, every line break an Enter) is rebuilt as the one `Event::Paste` it
//! was, so a pasted line break never presses Enter. It ends at its
//! `ESC[201~`, at any other event, or after [`PASTE_WAIT`] of quiet
//! (crossterm drops an unsplit `ESC[201~`).

use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

/// How long a lone Esc waits for the rest of a split report.
pub const ESC_WAIT: Duration = Duration::from_millis(30);

/// How long a paste whose start was split waits for more of its text when
/// its end marker never comes (crossterm drops an unsplit `ESC[201~`).
pub const PASTE_WAIT: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct EscJoin {
    /// A held Esc and the characters after it.
    held: Vec<KeyEvent>,
    since: Option<Instant>,
    /// The text of a paste whose start was split, while it goes on.
    paste: Option<String>,
}

enum Report {
    /// Could still become a mouse report.
    Partial,
    Done(MouseEvent),
    Not,
}

impl EscJoin {
    /// Feed one event from crossterm; whatever is ready goes to `out`.
    pub fn push(&mut self, ev: Event, now: Instant, out: &mut Vec<Event>) {
        if self.paste.is_some() {
            return self.push_paste(ev, now, out);
        }
        if self.held.is_empty() {
            match ev {
                Event::Key(k) if is_bare_esc(&k) => self.hold(k, now),
                ev => out.push(ev),
            }
            return;
        }
        let Event::Key(k) = ev else {
            self.release(out);
            return self.push(ev, now, out);
        };
        if !matches!(k.code, KeyCode::Char(_)) || k.kind != KeyEventKind::Press {
            self.release(out);
            return self.push(Event::Key(k), now, out);
        }
        self.held.push(k);
        let text: String = self.held[1..]
            .iter()
            .filter_map(|k| match k.code {
                KeyCode::Char(c) => Some(c),
                _ => None,
            })
            .collect();
        if text == PASTE_START {
            self.held.clear();
            self.paste = Some(String::new());
            self.since = Some(now);
            return;
        }
        match parse(&text) {
            Report::Partial => {}
            Report::Done(m) => {
                self.held.clear();
                self.since = None;
                out.push(Event::Mouse(m));
            }
            Report::Not => self.release(out),
        }
    }

    /// When a held Esc must be released if nothing more arrives.
    pub fn deadline(&self) -> Option<Instant> {
        let wait = if self.paste.is_some() {
            PASTE_WAIT
        } else {
            ESC_WAIT
        };
        self.since.map(|t| t + wait)
    }

    /// Release a held Esc (or end a split paste) whose wait is over.
    pub fn expire(&mut self, now: Instant, out: &mut Vec<Event>) {
        if self.deadline().is_some_and(|d| now >= d) {
            if self.paste.is_some() {
                self.end_paste(out);
            } else {
                self.release(out);
            }
        }
    }

    /// One event while a split paste goes on: its text, its end marker, or
    /// anything else, which ends it.
    fn push_paste(&mut self, ev: Event, now: Instant, out: &mut Vec<Event>) {
        let Event::Key(k) = ev else {
            self.end_paste(out);
            return self.push(ev, now, out);
        };
        let plain = k.kind == KeyEventKind::Press
            && !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if !self.held.is_empty() || is_bare_esc(&k) {
            // Maybe the end marker, split like the start was.
            self.held.push(k);
            let text: String = self.held[1..]
                .iter()
                .filter_map(|k| match k.code {
                    KeyCode::Char(c) => Some(c),
                    _ => None,
                })
                .collect();
            let all_chars = self.held[1..]
                .iter()
                .all(|k| matches!(k.code, KeyCode::Char(_)));
            if all_chars && text == PASTE_END {
                self.held.clear();
                self.end_paste(out);
            } else if !(all_chars && PASTE_END.starts_with(&text)) {
                let held = std::mem::take(&mut self.held);
                self.end_paste(out);
                for k in held {
                    self.push(Event::Key(k), now, out);
                }
            } else {
                self.since = Some(now);
            }
            return;
        }
        let c = match k.code {
            KeyCode::Char(c) if plain => c,
            KeyCode::Enter if plain => '\n',
            KeyCode::Tab if plain => '\t',
            _ => {
                self.end_paste(out);
                return self.push(Event::Key(k), now, out);
            }
        };
        if let Some(p) = self.paste.as_mut() {
            p.push(c);
        }
        self.since = Some(now);
    }

    fn end_paste(&mut self, out: &mut Vec<Event>) {
        self.held.clear();
        self.since = None;
        if let Some(p) = self.paste.take() {
            out.push(Event::Paste(p));
        }
    }

    fn hold(&mut self, k: KeyEvent, now: Instant) {
        self.held.push(k);
        self.since = Some(now);
    }

    fn release(&mut self, out: &mut Vec<Event>) {
        out.extend(self.held.drain(..).map(Event::Key));
        self.since = None;
    }
}

/// What follows the ESC of a bracketed paste's start and end markers.
const PASTE_START: &str = "[200~";
const PASTE_END: &str = "[201~";

fn is_bare_esc(k: &KeyEvent) -> bool {
    k.code == KeyCode::Esc && k.modifiers.is_empty() && k.kind == KeyEventKind::Press
}

/// `text` is what followed the Esc: SGR `[<b;x;yM` (or `m` on release) or
/// urxvt `[b;x;yM`, the two encodings crossterm's mouse capture asks for.
fn parse(text: &str) -> Report {
    let Some(rest) = text.strip_prefix('[') else {
        return if text.is_empty() {
            Report::Partial
        } else {
            Report::Not
        };
    };
    let (sgr, body) = match rest.strip_prefix('<') {
        Some(b) => (true, b),
        None if rest.is_empty() => return Report::Partial,
        None => (false, rest),
    };
    let (fields, end) = match body
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == ';'))
    {
        None => (body, None),
        Some((i, c)) if i + c.len_utf8() == body.len() => (&body[..i], Some(c)),
        Some(_) => return Report::Not,
    };
    let nums: Vec<&str> = fields.split(';').collect();
    if nums.len() > 3
        || nums[..nums.len().saturating_sub(1)]
            .iter()
            .any(|n| n.is_empty())
    {
        return Report::Not;
    }
    let Some(end) = end else {
        return Report::Partial;
    };
    let released = match end {
        'M' => false,
        'm' if sgr => true,
        _ => return Report::Not,
    };
    let vals: Option<Vec<u16>> = nums.iter().map(|n| n.parse().ok()).collect();
    match vals.as_deref() {
        Some(&[cb, x, y]) if sgr || cb >= 32 => {
            let cb = if sgr { cb } else { cb - 32 };
            decode(cb, x, y, released).map_or(Report::Not, Report::Done)
        }
        _ => Report::Not,
    }
}

/// crossterm's own reading of a button byte (`parse_cb`), so a rejoined
/// report is the same event an unsplit one would have been.
fn decode(cb: u16, x: u16, y: u16, released: bool) -> Option<MouseEvent> {
    let button = (cb & 0b11) | ((cb & 0b1100_0000) >> 4);
    let dragging = cb & 0b10_0000 != 0;
    let kind = match (button, dragging) {
        (0, false) => MouseEventKind::Down(MouseButton::Left),
        (1, false) => MouseEventKind::Down(MouseButton::Middle),
        (2, false) => MouseEventKind::Down(MouseButton::Right),
        (0, true) => MouseEventKind::Drag(MouseButton::Left),
        (1, true) => MouseEventKind::Drag(MouseButton::Middle),
        (2, true) => MouseEventKind::Drag(MouseButton::Right),
        (3, false) => MouseEventKind::Up(MouseButton::Left),
        (3, true) | (4, true) | (5, true) => MouseEventKind::Moved,
        (4, false) => MouseEventKind::ScrollUp,
        (5, false) => MouseEventKind::ScrollDown,
        (6, false) => MouseEventKind::ScrollLeft,
        (7, false) => MouseEventKind::ScrollRight,
        _ => return None,
    };
    let kind = match (kind, released) {
        (MouseEventKind::Down(b), true) => MouseEventKind::Up(b),
        (k, _) => k,
    };
    let mut modifiers = KeyModifiers::empty();
    if cb & 0b100 != 0 {
        modifiers |= KeyModifiers::SHIFT;
    }
    if cb & 0b1000 != 0 {
        modifiers |= KeyModifiers::ALT;
    }
    if cb & 0b1_0000 != 0 {
        modifiers |= KeyModifiers::CONTROL;
    }
    Some(MouseEvent {
        kind,
        column: x.saturating_sub(1),
        row: y.saturating_sub(1),
        modifiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{
        KeyCode, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        })
    }

    /// The key events crossterm returns for `ESC` read alone, then `rest`.
    fn split(rest: &str) -> Vec<Event> {
        let mut v = vec![key(KeyCode::Esc)];
        v.extend(rest.chars().map(|c| key(KeyCode::Char(c))));
        v
    }

    fn feed(j: &mut EscJoin, evs: Vec<Event>, t: Instant) -> Vec<Event> {
        let mut out = vec![];
        for e in evs {
            j.push(e, t, &mut out);
        }
        out
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        })
    }

    #[test]
    fn a_split_sgr_motion_report_comes_back_as_one_mouse_event() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let out = feed(&mut j, split("[<35;60;20M"), t);
        assert_eq!(
            out,
            [mouse(MouseEventKind::Moved, 59, 19, KeyModifiers::NONE)]
        );
        assert_eq!(j.deadline(), None);
    }

    #[test]
    fn split_presses_releases_drags_and_wheels_decode_like_crossterm() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let mut evs = split("[<0;5;6M");
        evs.extend(split("[<0;5;6m"));
        evs.extend(split("[<32;7;6M"));
        evs.extend(split("[<64;1;1M"));
        evs.extend(split("[<65;1;1M"));
        evs.extend(split("[<6;2;3M")); // right button with Shift
        evs.extend(split("[<35;1;1M"));
        let out = feed(&mut j, evs, t);
        let none = KeyModifiers::NONE;
        assert_eq!(
            out,
            [
                mouse(MouseEventKind::Down(MouseButton::Left), 4, 5, none),
                mouse(MouseEventKind::Up(MouseButton::Left), 4, 5, none),
                mouse(MouseEventKind::Drag(MouseButton::Left), 6, 5, none),
                mouse(MouseEventKind::ScrollUp, 0, 0, none),
                mouse(MouseEventKind::ScrollDown, 0, 0, none),
                mouse(
                    MouseEventKind::Down(MouseButton::Right),
                    1,
                    2,
                    KeyModifiers::SHIFT
                ),
                mouse(MouseEventKind::Moved, 0, 0, none),
            ]
        );
    }

    #[test]
    fn a_split_urxvt_report_is_rejoined_too() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        // urxvt (1015) sends the button code plus 32: 32 is a left press.
        let out = feed(&mut j, split("[32;10;4M"), t);
        assert_eq!(
            out,
            [mouse(
                MouseEventKind::Down(MouseButton::Left),
                9,
                3,
                KeyModifiers::NONE
            )]
        );
    }

    #[test]
    fn a_real_esc_goes_through_once_its_wait_is_over() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        assert!(feed(&mut j, vec![key(KeyCode::Esc)], t).is_empty());
        assert_eq!(j.deadline(), Some(t + ESC_WAIT));
        let mut out = vec![];
        j.expire(t + ESC_WAIT / 2, &mut out);
        assert!(out.is_empty(), "too early");
        j.expire(t + ESC_WAIT, &mut out);
        assert_eq!(out, [key(KeyCode::Esc)]);
        assert_eq!(j.deadline(), None);
    }

    #[test]
    fn keys_after_esc_that_are_not_a_report_go_through_in_order() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        // Esc then "[a": a bracket and a letter, not a mouse report.
        let out = feed(&mut j, split("[a"), t);
        assert_eq!(out, split("[a"));
        // Esc then Esc: the first goes through, the second waits.
        let out = feed(&mut j, vec![key(KeyCode::Esc), key(KeyCode::Esc)], t);
        assert_eq!(out, [key(KeyCode::Esc)]);
        assert!(j.deadline().is_some());
        // Esc then a mouse event: both, in order.
        let m = mouse(MouseEventKind::Moved, 1, 1, KeyModifiers::NONE);
        let out = feed(&mut j, vec![m.clone()], t);
        assert_eq!(out, [key(KeyCode::Esc), m]);
    }

    #[test]
    fn a_report_cut_off_for_good_goes_through_as_keys() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        assert!(feed(&mut j, split("[<35;6"), t).is_empty());
        let mut out = vec![];
        j.expire(t + ESC_WAIT, &mut out);
        assert_eq!(out, split("[<35;6"));
    }

    #[test]
    fn events_without_a_held_esc_pass_straight_through() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let evs = vec![
            key(KeyCode::Char('q')),
            Event::Resize(80, 24),
            mouse(MouseEventKind::Moved, 3, 3, KeyModifiers::NONE),
        ];
        assert_eq!(feed(&mut j, evs.clone(), t), evs);
        assert_eq!(j.deadline(), None);
    }

    /// A paste whose start crossterm read with its ESC alone (`ESC` read
    /// alone, then `[200~` and the text as keys, each line break an Enter).
    fn split_paste(text: &str, end: &str) -> Vec<Event> {
        let mut v = split("[200~");
        for c in text.chars() {
            v.push(key(match c {
                '\r' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                c => KeyCode::Char(c),
            }));
        }
        v.extend(split(end));
        v
    }

    #[test]
    fn a_paste_split_after_its_esc_comes_back_as_one_paste() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let out = feed(&mut j, split_paste("1\r2\t3", "[201~"), t);
        assert_eq!(out, [Event::Paste("1\n2\t3".into())], "no Enter, no keys");
        assert_eq!(j.deadline(), None);
    }

    #[test]
    fn a_split_paste_whose_end_went_missing_ends_when_input_goes_quiet() {
        // crossterm drops an unsplit `ESC[201~` it cannot parse as a key.
        let t = Instant::now();
        let mut j = EscJoin::default();
        let mut evs = split("[200~");
        evs.extend("ab".chars().map(|c| key(KeyCode::Char(c))));
        evs.push(key(KeyCode::Enter));
        assert!(
            feed(&mut j, evs, t).is_empty(),
            "nothing while it may go on"
        );
        let mut out = vec![];
        j.expire(t + ESC_WAIT, &mut out);
        assert!(out.is_empty(), "a paste waits longer than an Esc");
        j.expire(t + PASTE_WAIT, &mut out);
        assert_eq!(out, [Event::Paste("ab\n".into())]);
        assert_eq!(j.deadline(), None);
        // Then keys are keys again.
        assert_eq!(
            feed(&mut j, vec![key(KeyCode::Enter)], t),
            [key(KeyCode::Enter)]
        );
    }

    #[test]
    fn a_split_paste_ends_at_any_other_event() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let mut evs = split("[200~");
        evs.push(key(KeyCode::Char('x')));
        let m = mouse(MouseEventKind::Moved, 1, 1, KeyModifiers::NONE);
        evs.push(m.clone());
        assert_eq!(feed(&mut j, evs, t), [Event::Paste("x".into()), m]);
    }

    // camera-hub-tui's cases for the same hole (tui-kit 0.9.0), kept with
    // epics-tui's longer paste wait.
    #[test]
    fn camera_a_paste_with_a_split_start_marker_is_one_paste_not_keys() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let mut evs = split("[200~0.0");
        evs.push(key(KeyCode::Enter));
        evs.extend("25".chars().map(|c| key(KeyCode::Char(c))));
        evs.extend(split("[201~"));
        evs.push(key(KeyCode::Char('x')));
        let out = feed(&mut j, evs, t);
        assert_eq!(
            out,
            [Event::Paste("0.0\n25".into()), key(KeyCode::Char('x'))]
        );
        assert_eq!(j.deadline(), None);
    }

    #[test]
    fn camera_a_split_paste_that_loses_its_end_marker_is_still_a_paste() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        let mut evs = split("[200~ab");
        evs.push(key(KeyCode::Enter));
        assert!(feed(&mut j, evs, t).is_empty());
        let mut out = vec![];
        j.expire(t + PASTE_WAIT, &mut out);
        assert_eq!(out, [Event::Paste("ab\n".into())]);
        let mut evs = split("[200~q");
        let m = mouse(MouseEventKind::Moved, 1, 1, KeyModifiers::NONE);
        evs.push(m.clone());
        assert_eq!(feed(&mut j, evs, t), [Event::Paste("q".into()), m]);
    }

    #[test]
    fn camera_a_held_paste_waits_while_it_keeps_arriving() {
        let t = Instant::now();
        let mut j = EscJoin::default();
        feed(&mut j, split("[200~a"), t);
        let later = t + PASTE_WAIT / 2;
        feed(&mut j, vec![key(KeyCode::Char('b'))], later);
        let mut out = vec![];
        j.expire(t + PASTE_WAIT, &mut out);
        assert!(out.is_empty(), "still arriving");
        j.expire(later + PASTE_WAIT, &mut out);
        assert_eq!(out, [Event::Paste("ab".into())]);
    }
}
