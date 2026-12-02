//! What the terminal can do, decided once at startup, and the finished
//! frame brought down to it: three tiers, every view in each.
//!
//! - Pictures: kitty graphics answered (Ghostty, kitty, WezTerm); with
//!   synchronized output (mode 2026) and pixel mouse reports (1016) where
//!   the terminal reports them.
//! - Text: braille and half blocks in true color (the W5 xterm).
//! - Old text: 256 or 16 colors mapped from the same palette, and block
//!   characters instead of braille (a font without it, the Linux console).

use crossterm::event::MouseEvent;
use ratatui::buffer::Buffer;
use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colors {
    True,
    C256,
    C16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Pictures,
    Text,
    Old,
}

/// What the terminal can do.
#[derive(Debug, Clone, PartialEq)]
pub struct Caps {
    /// Kitty graphics.
    pub images: bool,
    pub colors: Colors,
    /// The font has braille (it can't be asked; `PLOT_TUI_BRAILLE=off`).
    pub braille: bool,
    /// Synchronized output (mode 2026): frames appear whole.
    pub sync: bool,
    /// SGR pixel mouse reports (mode 1016), used with pictures.
    pub pixel_mouse: bool,
    /// The terminal's background (OSC 11), when it said.
    pub bg: Option<(u8, u8, u8)>,
    /// What it calls itself (XTVERSION, or xterm's DA2).
    pub name: Option<String>,
    /// No waterfall and no 3D: they repaint the whole screen in color,
    /// which xterm draws too slowly to be of use (`PLOT_TUI_HEAVY`).
    pub light: bool,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            images: false,
            colors: Colors::True,
            braille: true,
            sync: false,
            pixel_mouse: false,
            bg: None,
            name: None,
            light: false,
        }
    }
}

impl Caps {
    pub fn tier(&self) -> Tier {
        if self.images {
            Tier::Pictures
        } else if self.braille && self.colors == Colors::True {
            Tier::Text
        } else {
            Tier::Old
        }
    }

    /// For the header: how plots are drawn here.
    pub fn label(&self) -> &'static str {
        match self.tier() {
            Tier::Pictures => "▣ pixels",
            Tier::Text => "⠿ braille",
            Tier::Old if self.braille => "⠿ braille",
            Tier::Old => "▀ blocks",
        }
    }
}

/// A DECRQM reply's state for `mode` (0 unknown, 1 set, 2 reset, 3/4
/// permanently set/reset).
fn decrqm(s: &str, mode: u32) -> Option<u8> {
    let key = format!("\x1b[?{mode};");
    let at = s.find(&key)? + key.len();
    let rest = &s[at..];
    let end = rest.find("$y")?;
    rest[..end].parse().ok()
}

/// The background from an OSC 11 reply (`rgb:RRRR/GGGG/BBBB`, 1–4 hex
/// digits a channel).
fn osc11(s: &str) -> Option<(u8, u8, u8)> {
    let at = s.find("\x1b]11;rgb:")? + "\x1b]11;rgb:".len();
    let rest = &s[at..];
    let end = rest.find(['\x1b', '\x07'])?;
    let ch: Vec<u8> = rest[..end]
        .split('/')
        .map(|h| {
            let v = u32::from_str_radix(h, 16).ok()?;
            let max = (1u32 << (4 * h.len() as u32)) - 1;
            Some((v * 255 / max.max(1)) as u8)
        })
        .collect::<Option<_>>()?;
    (ch.len() == 3).then(|| (ch[0], ch[1], ch[2]))
}

fn name_of(s: &str) -> Option<String> {
    if let Some(at) = s.find("\x1bP>|") {
        let rest = &s[at + 4..];
        if let Some(end) = rest.find('\x1b') {
            return Some(rest[..end].to_string());
        }
    }
    // xterm's DA2: ESC [ > 41 ; version ; 0 c
    let at = s.find("\x1b[>41;")? + "\x1b[>41;".len();
    let v: String = s[at..].chars().take_while(char::is_ascii_digit).collect();
    (!v.is_empty()).then(|| format!("xterm {v}"))
}

/// The terminal's replies to the startup probe, and the environment.
pub fn from_replies(reply: &[u8], env: &[(String, String)]) -> Caps {
    let s = String::from_utf8_lossy(reply);
    let get = |k: &str| {
        env.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.to_ascii_lowercase())
            .unwrap_or_default()
    };
    let forced = get("PLOT_TUI_GRAPHICS");
    let term = get("TERM");
    let name = name_of(&s);
    let lname = name.as_deref().unwrap_or("").to_ascii_lowercase();
    let old = forced == "old";
    let text = matches!(forced.as_str(), "text" | "off" | "braille" | "no" | "0") || old;
    let tmux = !get("TMUX").is_empty();
    let images = if forced == "kitty" {
        true
    } else {
        !text && !tmux && s.contains("\x1b_Gi=31;OK")
    };
    let mut colors = match get("PLOT_TUI_COLORS").as_str() {
        "16" => Colors::C16,
        "256" => Colors::C256,
        "true" | "24bit" | "truecolor" => Colors::True,
        // xterm itself takes 24-bit colors but pays for each new one (a
        // heat map in half blocks took it a second a frame over forwarded
        // X, a sixth of that in 256 colors): 256 unless asked otherwise.
        _ if lname.starts_with("xterm") && term.contains("256") => Colors::C256,
        _ if matches!(get("COLORTERM").as_str(), "truecolor" | "24bit") => Colors::True,
        _ if ["ghostty", "kitty", "wezterm"]
            .iter()
            .any(|n| lname.starts_with(n)) =>
        {
            Colors::True
        }
        _ if term.contains("256") => Colors::C256,
        _ => Colors::C16,
    };
    if old && colors == Colors::True {
        colors = Colors::C256;
    }
    let braille =
        !old && term != "linux" && !matches!(get("PLOT_TUI_BRAILLE").as_str(), "off" | "no" | "0");
    let on = |m| matches!(decrqm(&s, m), Some(1..=4));
    Caps {
        images,
        colors,
        braille,
        sync: on(2026),
        pixel_mouse: images && matches!(decrqm(&s, 1016), Some(1 | 2)),
        bg: osc11(&s),
        // xterm without pictures, unless asked for; or asked off anywhere.
        light: match get("PLOT_TUI_HEAVY").as_str() {
            "on" | "yes" | "1" => false,
            "off" | "no" | "0" => true,
            _ => lname.starts_with("xterm") && !images,
        },
        name,
    }
}

const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

fn dist(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let d = |x: u8, y: u8| (i32::from(x) - i32::from(y)).pow(2) as u32;
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// The nearest xterm-256 color (6×6×6 cube or gray ramp).
fn to_256(c: (u8, u8, u8)) -> u8 {
    let level = |v: u8| {
        (0..6)
            .min_by_key(|&i| (i32::from(CUBE[i]) - i32::from(v)).abs())
            .unwrap_or(0)
    };
    let (r, g, b) = (level(c.0), level(c.1), level(c.2));
    let cube = (CUBE[r], CUBE[g], CUBE[b]);
    let avg = (u32::from(c.0) + u32::from(c.1) + u32::from(c.2)) / 3;
    let k = (avg.saturating_sub(8) + 5) / 10;
    let k = k.min(23) as u8;
    let gray = 8 + 10 * k;
    if dist(c, (gray, gray, gray)) < dist(c, cube) {
        232 + k
    } else {
        (16 + 36 * r + 6 * g + b) as u8
    }
}

const SIXTEEN: [(Color, (u8, u8, u8)); 16] = [
    (Color::Black, (0, 0, 0)),
    (Color::Red, (205, 0, 0)),
    (Color::Green, (0, 205, 0)),
    (Color::Yellow, (205, 205, 0)),
    (Color::Blue, (0, 0, 238)),
    (Color::Magenta, (205, 0, 205)),
    (Color::Cyan, (0, 205, 205)),
    (Color::Gray, (229, 229, 229)),
    (Color::DarkGray, (127, 127, 127)),
    (Color::LightRed, (255, 0, 0)),
    (Color::LightGreen, (0, 255, 0)),
    (Color::LightYellow, (255, 255, 0)),
    (Color::LightBlue, (92, 92, 255)),
    (Color::LightMagenta, (255, 0, 255)),
    (Color::LightCyan, (0, 255, 255)),
    (Color::White, (255, 255, 255)),
];

fn rgb_of_indexed(i: u8) -> Option<(u8, u8, u8)> {
    match i {
        0..=15 => Some(SIXTEEN[usize::from(i)].1),
        16..=231 => {
            let k = i - 16;
            Some((
                CUBE[usize::from(k / 36)],
                CUBE[usize::from(k / 6 % 6)],
                CUBE[usize::from(k % 6)],
            ))
        }
        _ => {
            let g = 8 + 10 * (i - 232);
            Some((g, g, g))
        }
    }
}

fn map_color(c: Color, colors: Colors) -> Color {
    let rgb = match c {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(i) if colors == Colors::C16 => rgb_of_indexed(i),
        _ => None,
    };
    let Some(rgb) = rgb else {
        return c;
    };
    match colors {
        Colors::True => c,
        Colors::C256 => Color::Indexed(to_256(rgb)),
        Colors::C16 => to_16(rgb),
    }
}

/// The 16-colour pick: a grey stays the nearest grey; a colour keeps its
/// hue (red, yellow, green, cyan, blue, magenta), bright when its top
/// channel is; a dark colour with a little tint is grey. Plain nearest-RGB sends muted theme colours (a soft green
/// and a soft red alike) to dark grey, and status words would merge. From
/// the hubs' `palette.rs` (bcm-hub-tui 0.4.0).
fn to_16(c: (u8, u8, u8)) -> Color {
    let (r, g, b) = (f64::from(c.0), f64::from(c.1), f64::from(c.2));
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    // grey when the channels are within a fifth of the top one, or within
    // 24 counts: dark theme backgrounds carry a few counts of blue
    if mx - mn < (0.2 * mx).max(24.0) {
        const GREYS: [Color; 4] = [Color::Black, Color::DarkGray, Color::Gray, Color::White];
        return SIXTEEN
            .iter()
            .filter(|(col, _)| GREYS.contains(col))
            .min_by_key(|(_, v)| dist(c, *v))
            .map_or(Color::Gray, |(col, _)| *col);
    }
    let d = mx - mn;
    let hue = if mx == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let pair = match ((hue + 30.0).rem_euclid(360.0) / 60.0) as u8 {
        0 => (Color::Red, Color::LightRed),
        1 => (Color::Yellow, Color::LightYellow),
        2 => (Color::Green, Color::LightGreen),
        3 => (Color::Cyan, Color::LightCyan),
        4 => (Color::Blue, Color::LightBlue),
        _ => (Color::Magenta, Color::LightMagenta),
    };
    if mx > 216.0 {
        pair.1
    } else {
        pair.0
    }
}

/// A braille cell as a block: which halves have dots.
fn block_of(ch: char) -> Option<char> {
    let u = ch as u32;
    if !(0x2800..=0x28FF).contains(&u) {
        return None;
    }
    let bits = u - 0x2800;
    let top = bits & (0x01 | 0x02 | 0x08 | 0x10) != 0;
    let bottom = bits & (0x04 | 0x20 | 0x40 | 0x80) != 0;
    Some(match (top, bottom) {
        (true, true) => '█',
        (true, false) => '▀',
        (false, true) => '▄',
        (false, false) => ' ',
    })
}

/// Bring a finished frame down to what the terminal shows: colors mapped
/// to 256 or 16, braille to half blocks.
pub fn downgrade(buf: &mut Buffer, caps: &Caps) {
    if caps.colors == Colors::True && caps.braille {
        return;
    }
    for cell in buf.content.iter_mut() {
        if !caps.braille {
            if let Some(b) = cell.symbol().chars().next().and_then(block_of) {
                cell.set_char(b);
            }
        }
        if caps.colors != Colors::True {
            cell.fg = map_color(cell.fg, caps.colors);
            cell.bg = map_color(cell.bg, caps.colors);
        }
    }
}

/// A mouse report in pixels (mode 1016) as the cell it falls in, and the
/// pixel position itself.
pub fn pixel_mouse(ev: MouseEvent, cell: (u32, u32)) -> (MouseEvent, (u32, u32)) {
    let px = (u32::from(ev.column), u32::from(ev.row));
    let col = (px.0 / cell.0.max(1)).min(u32::from(u16::MAX)) as u16;
    let row = (px.1 / cell.1.max(1)).min(u32::from(u16::MAX)) as u16;
    (
        MouseEvent {
            column: col,
            row,
            ..ev
        },
        px,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn dark_backgrounds_stay_black_in_sixteen_colours() {
        // The themes' night, panels and buttons, the error bar and the shot
        // backdrop carry a few counts of blue: a hue picked from those
        // turned every window solid blue on TERM=xterm.
        for (r, g, b) in [
            (0x0B, 0x0D, 0x10),
            (0x22, 0x26, 0x2C),
            (0x30, 0x35, 0x3D),
            (0x35, 0x3B, 0x45),
            (0x1B, 0x1F, 0x26),
            (0x36, 0x3E, 0x4A),
            (0x32, 0x3A, 0x46),
            (14, 16, 20),
            (0x12, 0x14, 0x18),
        ] {
            let got = super::map_color(Color::Rgb(r, g, b), Colors::C16);
            assert!(
                matches!(got, Color::Black | Color::DarkGray),
                "#{r:02X}{g:02X}{b:02X} -> {got:?}"
            );
        }
    }

    #[test]
    fn sixteen_colours_keep_the_hue_of_muted_colours() {
        // From the hubs' palette.rs: nearest-RGB sent a soft green and a
        // soft red alike to dark grey, and status words merged.
        let c16 = |r, g, b| super::map_color(Color::Rgb(r, g, b), Colors::C16);
        assert_eq!(c16(0x80, 0xBF, 0x98), Color::Green, "Soft's OK");
        assert_eq!(c16(0xD9, 0x8A, 0x80), Color::LightRed, "Soft's alert");
        assert_eq!(
            c16(0x56, 0xB4, 0xE9),
            Color::LightCyan,
            "Okabe-Ito sky blue"
        );
        assert_eq!(c16(0x7B, 0x84, 0x90), Color::DarkGray, "dim stays grey");
        assert_eq!(c16(0, 0, 0), Color::Black);
        assert_eq!(c16(250, 10, 10), Color::LightRed);
        // An xterm-256 index is read as its colour first.
        assert_eq!(
            super::map_color(Color::Indexed(196), Colors::C16),
            Color::LightRed
        );
    }

    use super::*;
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::Color;

    fn env(kv: &[(&str, &str)]) -> Vec<(String, String)> {
        kv.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn ghostty_replies_give_the_pictures_tier() {
        let reply = b"\x1bP>|ghostty 1.3.1\x1b\\\x1b[?2026;2$y\x1b[?1016;2$y\
\x1b]11;rgb:2828/2c2c/3434\x1b\\\x1b_Gi=31;OK\x1b\\\x1b[6;21;10t\x1b[?62;22c";
        let c = from_replies(reply, &env(&[("TERM", "xterm-ghostty")]));
        assert!(c.images && c.sync && c.pixel_mouse && c.braille);
        assert_eq!(c.colors, Colors::True);
        assert_eq!(c.bg, Some((40, 44, 52)));
        assert_eq!(c.name.as_deref(), Some("ghostty 1.3.1"));
        assert_eq!(c.tier(), Tier::Pictures);
    }

    #[test]
    fn w5_xterm_is_text_256_colors_braille() {
        let reply = b"\x1b[>41;366;0c\x1b[?2026;0$y\x1b[?63;1;2;6;4;9;15;16;22;28;29c";
        let e = env(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]);
        let c = from_replies(reply, &e);
        assert!(!c.images && !c.sync && !c.pixel_mouse && c.braille);
        // xterm draws 256 colors several times faster than 24-bit ones.
        assert_eq!(c.colors, Colors::C256);
        assert_eq!(c.name.as_deref(), Some("xterm 366"));
        assert_eq!(c.label(), "⠿ braille");
        // And no waterfall or 3D there, unless asked for.
        assert!(c.light);
        let mut heavy = e.clone();
        heavy.push(("PLOT_TUI_HEAVY".into(), "on".into()));
        assert!(!from_replies(reply, &heavy).light);
        // Asked for, it gets them; and another terminal that says
        // truecolor keeps it.
        let mut asked = e.clone();
        asked.push(("PLOT_TUI_COLORS".into(), "true".into()));
        assert_eq!(from_replies(reply, &asked).colors, Colors::True);
        let other = from_replies(b"\x1bP>|tmux 3.4\x1b\\\x1b[?62c", &e);
        assert_eq!(other.colors, Colors::True);
        assert_eq!(other.tier(), Tier::Text);
        // Another text terminal keeps every view; any can be told not to.
        assert!(!other.light);
        let mut off = e.clone();
        off.push(("PLOT_TUI_HEAVY".into(), "off".into()));
        assert!(from_replies(b"\x1bP>|tmux 3.4\x1b\\\x1b[?62c", &off).light);
    }

    #[test]
    fn no_colorterm_xterm_gets_256() {
        let c = from_replies(b"\x1b[?1;2c", &env(&[("TERM", "xterm-256color")]));
        assert_eq!(c.colors, Colors::C256);
        let c = from_replies(b"\x1b[?1;2c", &env(&[("TERM", "linux")]));
        assert_eq!((c.colors, c.braille), (Colors::C16, false));
        assert_eq!(c.tier(), Tier::Old);
        // Forced: old text, braille off, fewer colors.
        let e = env(&[
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("PLOT_TUI_GRAPHICS", "old"),
        ]);
        let c = from_replies(b"\x1b_Gi=31;OK\x1b\\\x1b[?1;2c", &e);
        assert!(!c.images && !c.braille);
        assert_eq!(c.colors, Colors::C256);
        let e = env(&[
            ("TERM", "xterm-ghostty"),
            ("PLOT_TUI_BRAILLE", "off"),
            ("PLOT_TUI_COLORS", "16"),
        ]);
        let c = from_replies(b"\x1b[?1;2c", &e);
        assert_eq!((c.colors, c.braille), (Colors::C16, false));
        // tmux: no pictures unless forced.
        let e = env(&[("TERM", "tmux-256color"), ("TMUX", "/tmp/x")]);
        assert!(!from_replies(b"\x1b_Gi=31;OK\x1b\\\x1b[?1c", &e).images);
    }

    #[test]
    fn downgrade_maps_rgb_to_256_and_braille_to_blocks() {
        let area = Rect::new(0, 0, 4, 1);
        let mut b = Buffer::empty(area);
        b[(0, 0)].set_char('⣿').set_fg(Color::Rgb(255, 0, 0));
        b[(1, 0)].set_char('⠉').set_fg(Color::Rgb(0, 0, 255));
        b[(2, 0)].set_char('⣀');
        b[(3, 0)].set_char('a').set_bg(Color::Rgb(0x22, 0x26, 0x2C));
        let caps = Caps {
            colors: Colors::C256,
            braille: false,
            ..Caps::default()
        };
        downgrade(&mut b, &caps);
        assert_eq!(
            (b[(0, 0)].symbol(), b[(0, 0)].fg),
            ("█", Color::Indexed(196))
        );
        assert_eq!(
            (b[(1, 0)].symbol(), b[(1, 0)].fg),
            ("▀", Color::Indexed(21))
        );
        assert_eq!(b[(2, 0)].symbol(), "▄");
        assert_eq!(b[(3, 0)].symbol(), "a");
        assert!(
            matches!(b[(3, 0)].bg, Color::Indexed(235)),
            "{:?}",
            b[(3, 0)].bg
        );
        let mut b = Buffer::empty(area);
        b[(0, 0)].set_char('x').set_fg(Color::Rgb(250, 10, 10));
        downgrade(
            &mut b,
            &Caps {
                colors: Colors::C16,
                ..Caps::default()
            },
        );
        assert_eq!(b[(0, 0)].fg, Color::LightRed);
        // True color and braille: untouched.
        let mut b = Buffer::empty(area);
        b[(0, 0)].set_char('⣿').set_fg(Color::Rgb(1, 2, 3));
        downgrade(&mut b, &Caps::default());
        assert_eq!(
            (b[(0, 0)].symbol(), b[(0, 0)].fg),
            ("⣿", Color::Rgb(1, 2, 3))
        );
    }

    #[test]
    fn pixel_mouse_maps_to_cells() {
        let ev = MouseEvent {
            kind: MouseEventKind::Moved,
            column: 105,
            row: 47,
            modifiers: KeyModifiers::NONE,
        };
        let (cell_ev, px) = pixel_mouse(ev, (10, 20));
        assert_eq!((cell_ev.column, cell_ev.row), (10, 2));
        assert_eq!(px, (105, 47));
    }
}
