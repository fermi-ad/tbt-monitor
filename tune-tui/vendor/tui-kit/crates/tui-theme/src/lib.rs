//! The TUI palettes (from plot-tui). Five themes colour the whole window, its background,
//! its traces and its status words: Param Page (the default: amber on near
//! black, shared with Param Page), Soft (muted for long watches),
//! Colorblind (Okabe–Ito: status is blue, yellow and vermillion, never
//! green against red), High contrast (white and full colour on black) and
//! Light (dark ink on paper). Each theme paints its own background, so the
//! terminal's (Ghostty's grey, a dimmed window) never washes it out. A
//! trace keeps its colour's number, so switching re-colours every trace in
//! place.
pub mod store;

use ratatui::style::Color;
#[cfg(not(any(test, feature = "testing")))]
use std::sync::atomic::{AtomicU8, Ordering};

const fn rgb(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// How many trace colours each theme has: the first [`AUTO_COLORS`] in the
/// order traces are added, then four more to pick in a trace's style box.
pub const TRACE_COUNT: usize = 12;
/// How many of the trace colours are handed out to new traces.
pub const AUTO_COLORS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    ParamPage,
    Soft,
    Colorblind,
    HighContrast,
    Light,
}

/// One theme's colours.
pub struct Colors {
    /// The window's background: every cell the drawing leaves on the
    /// terminal's default gets it.
    pub bg: Color,
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub alert: Color,
    pub fg: Color,
    pub dim: Color,
    pub panel: Color,
    /// Face of a button: lighter than a panel, so it reads as something to press.
    pub button: Color,
    /// Background of whatever the pointer is over.
    pub hover: Color,
    pub ink: Color,
    /// The ACNET and EPICS badges in the trace list.
    pub acnet: Color,
    pub epics: Color,
    pub traces: [Color; TRACE_COUNT],
}

/// The dark themes' background: near black, so colours read the same on
/// any terminal.
const NIGHT: Color = rgb(0x0B0D10);

const SOFT: Colors = Colors {
    bg: NIGHT,
    accent: rgb(0x6FB3C8),
    ok: rgb(0x80BF98),
    warn: rgb(0xD4C27A),
    alert: rgb(0xD98A80),
    fg: rgb(0xC9CDD3),
    dim: rgb(0x9AA2AE),
    panel: rgb(0x22262C),
    button: rgb(0x30353D),
    hover: rgb(0x353B45),
    ink: rgb(0x000000),
    acnet: rgb(0xD9A066),
    epics: rgb(0xA9A1D9),
    traces: [
        rgb(0xD9A066), // amber
        rgb(0x7AA6D6), // blue
        rgb(0x8CC49A), // green
        rgb(0xC994C7), // rose
        rgb(0xD6C88A), // sand
        rgb(0x7FC4C2), // teal
        rgb(0xD99A8C), // coral
        rgb(0xA9A1D9), // lavender
        rgb(0xC8CCD2), // grey
        rgb(0xCF7F7F), // red
        rgb(0xA8C47A), // olive
        rgb(0x8296D6), // slate
    ],
};

/// Param Page's palette (shared with param-page-tui): its amber accent,
/// its status colours and its eight trace colours, then four more to pick.
/// Brighter and more saturated than before 0.26 on a painted near-black.
const PARAM_PAGE: Colors = Colors {
    bg: NIGHT,
    accent: rgb(0xFFA62B),
    ok: rgb(0x3EE08F),
    warn: rgb(0xFFDA3D),
    alert: rgb(0xFF5C4D),
    fg: rgb(0xEEF1F5),
    dim: rgb(0xA3ADBA),
    panel: rgb(0x1B1F26),
    button: rgb(0x363E4A),
    hover: rgb(0x323A46),
    ink: rgb(0x000000),
    acnet: rgb(0xFFA62B),
    epics: rgb(0xB9A2FF),
    traces: [
        rgb(0xFFA62B), // amber
        rgb(0x4DB8FF), // blue
        rgb(0x4FE07A), // green
        rgb(0xF276E4), // magenta
        rgb(0xFFE45C), // yellow
        rgb(0x3FE8E8), // cyan
        rgb(0xFF7F6B), // coral
        rgb(0xB9A2FF), // lavender
        rgb(0xF5F5F5), // white
        rgb(0xFF4D4D), // red
        rgb(0xA6F03C), // lime
        rgb(0x6B8CFF), // royal blue
    ],
};

/// Pure white text and full colour on black: every trace and status
/// colour at least 7:1, for a dimmed window or a bright room.
const HIGH_CONTRAST: Colors = Colors {
    bg: rgb(0x000000),
    accent: rgb(0xFFB000),
    ok: rgb(0x00FF66),
    warn: rgb(0xFFFF00),
    alert: rgb(0xFF6E5E),
    fg: rgb(0xFFFFFF),
    dim: rgb(0xCCCCCC),
    panel: rgb(0x1C1C1C),
    button: rgb(0x404040),
    hover: rgb(0x23426B),
    ink: rgb(0x000000),
    acnet: rgb(0xFFB000),
    epics: rgb(0xC79BFF),
    traces: [
        rgb(0xFFB000), // amber
        rgb(0x33C1FF), // blue
        rgb(0x00FF66), // green
        rgb(0xFF5CFF), // magenta
        rgb(0xFFFF00), // yellow
        rgb(0x00FFFF), // cyan
        rgb(0xFF8060), // coral
        rgb(0xB49CFF), // violet
        rgb(0xFFFFFF), // white
        rgb(0xFF6E6E), // red
        rgb(0xB0FF00), // lime
        rgb(0x8CA0FF), // periwinkle
    ],
};

/// Dark ink on paper: deep, saturated colours at least 4.5:1 on the
/// background; text on an accent fill is white.
const LIGHT: Colors = Colors {
    bg: rgb(0xE3E4E0),
    accent: rgb(0x8A4200),
    ok: rgb(0x05622E),
    warn: rgb(0x5C4800),
    alert: rgb(0xA01C16),
    fg: rgb(0x000000),
    dim: rgb(0x39404A),
    panel: rgb(0xF1F2EF),
    button: rgb(0xCDD2D8),
    hover: rgb(0xB9CFE8),
    ink: rgb(0xFFFFFF),
    acnet: rgb(0x8A4200),
    epics: rgb(0x5530B0),
    traces: [
        rgb(0x8A4200), // amber
        rgb(0x00509F), // blue
        rgb(0x0B6420), // green
        rgb(0x8A1A7E), // magenta
        rgb(0x5E4D00), // ochre
        rgb(0x005A61), // teal
        rgb(0xA0270F), // vermillion
        rgb(0x4B2FB0), // violet
        rgb(0xB4005A), // rose (#107: was a near-black, read as text)
        rgb(0x99001A), // crimson
        rgb(0x386000), // olive
        rgb(0x2038B0), // royal blue
    ],
};

/// Okabe and Ito's colour-blind safe set, its blue and green lifted to
/// read on a dark background.
const COLORBLIND: Colors = Colors {
    bg: NIGHT,
    accent: rgb(0x56B4E9),
    ok: rgb(0x56B4E9),
    warn: rgb(0xF0E442),
    alert: rgb(0xE8743B),
    fg: rgb(0xD0D4DA),
    dim: rgb(0x9AA2AE),
    panel: rgb(0x22262C),
    button: rgb(0x30353D),
    hover: rgb(0x353B45),
    ink: rgb(0x000000),
    acnet: rgb(0xE69F00),
    epics: rgb(0xCC79A7),
    traces: [
        rgb(0xE69F00), // orange
        rgb(0x56B4E9), // sky blue
        rgb(0x1FB58A), // bluish green
        rgb(0xF0E442), // yellow
        rgb(0xE8743B), // vermillion
        rgb(0xCC79A7), // reddish purple
        rgb(0xF0F0F0), // white
        rgb(0x7C8CF0), // blue, deeper than the sky blue
        rgb(0xBBBBBB), // grey
        rgb(0xF7C873),
        rgb(0x9AD3F5),
        rgb(0xE3A9C9),
    ],
};

impl Theme {
    /// In the order of the ☰ menu; a saved pick is its index, so new
    /// themes go at the end.
    pub const ALL: [Theme; 5] = [
        Theme::ParamPage,
        Theme::Soft,
        Theme::Colorblind,
        Theme::HighContrast,
        Theme::Light,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Theme::ParamPage => "Param Page",
            Theme::Soft => "Soft",
            Theme::Colorblind => "Colorblind",
            Theme::HighContrast => "High contrast",
            Theme::Light => "Light",
        }
    }

    /// A theme by its name, any case and with or without the space
    /// (`colourblind` and `cb` too; `vivid`, 0.12's bright theme, is Param
    /// Page's).
    pub fn parse(s: &str) -> Option<Theme> {
        match s
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-', '_'], "")
            .as_str()
        {
            "parampage" | "param" | "vivid" => Some(Theme::ParamPage),
            "soft" => Some(Theme::Soft),
            "colorblind" | "colourblind" | "cb" => Some(Theme::Colorblind),
            "highcontrast" | "hc" | "contrast" => Some(Theme::HighContrast),
            "light" | "day" => Some(Theme::Light),
            _ => None,
        }
    }

    pub fn colors(self) -> &'static Colors {
        match self {
            Theme::ParamPage => &PARAM_PAGE,
            Theme::Soft => &SOFT,
            Theme::Colorblind => &COLORBLIND,
            Theme::HighContrast => &HIGH_CONTRAST,
            Theme::Light => &LIGHT,
        }
    }

    fn code(self) -> u8 {
        self as u8
    }

    fn of(code: u8) -> Theme {
        Theme::ALL
            .get(usize::from(code))
            .copied()
            .unwrap_or(Theme::ParamPage)
    }
}

/// The program's theme. Tests keep theirs per thread (as gfx does its
/// mode), so one test's choice never colours another's.
#[cfg(not(any(test, feature = "testing")))]
static THEME: AtomicU8 = AtomicU8::new(0);

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static TEST_THEME: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

pub fn current() -> Theme {
    #[cfg(any(test, feature = "testing"))]
    {
        Theme::of(TEST_THEME.with(|t| t.get()))
    }
    #[cfg(not(any(test, feature = "testing")))]
    {
        Theme::of(THEME.load(Ordering::Relaxed))
    }
}

pub fn set(t: Theme) {
    #[cfg(any(test, feature = "testing"))]
    TEST_THEME.with(|c| c.set(t.code()));
    #[cfg(not(any(test, feature = "testing")))]
    THEME.store(t.code(), Ordering::Relaxed);
}

fn c() -> &'static Colors {
    current().colors()
}

pub fn bg() -> Color {
    c().bg
}
pub fn accent() -> Color {
    c().accent
}
pub fn ok() -> Color {
    c().ok
}
pub fn warn() -> Color {
    c().warn
}
pub fn alert() -> Color {
    c().alert
}
pub fn fg() -> Color {
    c().fg
}
pub fn dim() -> Color {
    c().dim
}
pub fn panel() -> Color {
    c().panel
}
pub fn button() -> Color {
    c().button
}
pub fn hover() -> Color {
    c().hover
}
pub fn ink() -> Color {
    c().ink
}
pub fn acnet() -> Color {
    c().acnet
}
pub fn epics() -> Color {
    c().epics
}

/// Give every cell the drawing left on the terminal's default colours (a
/// cell never touched, one `Clear` emptied, the open half of a half block)
/// the theme's background and text colour, so the terminal's own (Ghostty's
/// grey, a light xterm) never shows through.
///
/// Cells in `pictures` keep the terminal's background: kitty draws
/// plot-tui's images under any cell with a background of its own.
pub fn paint_defaults(buf: &mut ratatui::buffer::Buffer, pictures: &[ratatui::layout::Rect]) {
    let (b, f) = (bg(), fg());
    let area = buf.area;
    for (i, c) in buf.content.iter_mut().enumerate() {
        if c.fg == Color::Reset {
            c.fg = f;
        }
        if c.bg == Color::Reset {
            let w = area.width.max(1) as usize;
            let at =
                ratatui::layout::Position::new(area.x + (i % w) as u16, area.y + (i / w) as u16);
            if !pictures.iter().any(|r| r.contains(at)) {
                c.bg = b;
            }
        }
    }
}

/// Trace colour `k` (any number: it wraps).
pub fn trace(k: usize) -> Color {
    c().traces[k % TRACE_COUNT]
}

pub fn traces() -> &'static [Color; TRACE_COUNT] {
    &c().traces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else { panic!() };
        let f = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
    }

    #[test]
    fn names_parse_and_switching_recolours() {
        for t in Theme::ALL {
            assert_eq!(Theme::parse(t.label()), Some(t));
        }
        assert_eq!(Theme::parse("Colourblind"), Some(Theme::Colorblind));
        assert_eq!(Theme::parse("param-page"), Some(Theme::ParamPage));
        assert_eq!(Theme::parse("Vivid"), Some(Theme::ParamPage), "0.12's pick");
        assert_eq!(Theme::parse("neon"), None);
        assert_eq!(current(), Theme::ParamPage, "Param Page's is the default");
        assert_eq!(accent(), Color::Rgb(0xFF, 0xA6, 0x2B), "Param Page's amber");
        assert_eq!(trace(1), Color::Rgb(0x4D, 0xB8, 0xFF), "and its traces");
        let pp = trace(0);
        set(Theme::Soft);
        assert_ne!(trace(0), pp);
        set(Theme::ParamPage);
    }

    #[test]
    fn every_trace_reads_on_the_dark_panel_and_soft_is_softer() {
        let panel = lum(SOFT.panel);
        // Param Page's colours are kept exactly as Param Page has them.
        for t in [Theme::Soft, Theme::Colorblind] {
            for (k, c) in t.colors().traces.iter().enumerate() {
                let ratio = (lum(*c) + 0.05) / (panel + 0.05);
                assert!(ratio >= 4.5, "{t:?} trace {k}: contrast {ratio:.1}");
            }
        }
        // Soft: no trace as bright as Vivid's same colour.
        let sat = |c: Color| {
            let Color::Rgb(r, g, b) = c else { panic!() };
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            f64::from(mx - mn) / f64::from(mx.max(1))
        };
        for k in 0..AUTO_COLORS {
            assert!(sat(SOFT.traces[k]) < sat(PARAM_PAGE.traces[k]), "trace {k}");
        }
    }

    #[test]
    fn no_light_trace_is_a_grey_like_its_text() {
        // Issue #107: a near-black trace's legend name read as plain text.
        for (k, c) in LIGHT.traces.iter().enumerate() {
            let Color::Rgb(r, g, b) = *c else { panic!() };
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            let sat = f64::from(mx - mn) / f64::from(mx.max(1));
            assert!(sat > 0.5, "Light trace {k} is nearly grey ({sat:.2})");
        }
    }

    fn ratio(a: Color, b: Color) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn every_theme_reads_on_its_own_background() {
        for t in Theme::ALL {
            let c = t.colors();
            let floor = if t == Theme::HighContrast { 7.0 } else { 4.5 };
            let named = [
                ("accent", c.accent),
                ("ok", c.ok),
                ("warn", c.warn),
                ("alert", c.alert),
                ("acnet", c.acnet),
                ("epics", c.epics),
            ];
            let traces = c.traces.iter().enumerate().map(|(k, v)| (k, *v));
            for (what, v) in named
                .iter()
                .map(|(n, v)| (n.to_string(), *v))
                .chain(traces.map(|(k, v)| (format!("trace {k}"), v)))
            {
                let r = ratio(v, c.bg);
                assert!(r >= floor, "{t:?} {what}: {r:.2} on its background");
            }
            assert!(ratio(c.fg, c.bg) >= 7.0, "{t:?} text");
            assert!(ratio(c.dim, c.bg) >= 4.5, "{t:?} dim text");
            assert!(ratio(c.dim, c.panel) >= 4.5, "{t:?} dim text on a panel");
            // Buttons and panels carry text in these colours (the ☰
            // marks, the style box, Fit, the X–Y pills).
            for (what, v) in [
                ("accent", c.accent),
                ("dim", c.dim),
                ("warn", c.warn),
                ("ok", c.ok),
            ] {
                let r = ratio(v, c.button);
                assert!(r >= 4.5, "{t:?} {what} on a button: {r:.2}");
            }
            for (what, v) in [("accent", c.accent), ("ok", c.ok)] {
                let r = ratio(v, c.panel);
                assert!(r >= 4.5, "{t:?} {what} on a panel: {r:.2}");
            }
            assert!(ratio(c.ink, c.accent) >= 4.5, "{t:?} ink on the accent");
            assert_ne!(c.panel, c.bg, "{t:?}: a panel stands off the background");
        }
    }

    #[test]
    fn new_theme_names_parse() {
        for s in ["High contrast", "highcontrast", "hc", "contrast"] {
            assert_eq!(Theme::parse(s), Some(Theme::HighContrast), "{s}");
        }
        for s in ["Light", "light", "day"] {
            assert_eq!(Theme::parse(s), Some(Theme::Light), "{s}");
        }
        assert_eq!(
            Theme::ALL[..3],
            [Theme::ParamPage, Theme::Soft, Theme::Colorblind],
            "a saved pick keeps its theme"
        );
    }

    #[test]
    fn light_is_dark_ink_on_paper() {
        let l = Theme::Light.colors();
        assert!(lum(l.bg) > 0.7 && lum(l.fg) < 0.05);
        assert_eq!(l.ink, rgb(0xFFFFFF), "text on an accent fill is white");
        set(Theme::Light);
        assert_eq!(bg(), l.bg);
        set(Theme::ParamPage);
    }

    #[test]
    fn light_is_black_ink_on_grey_paper() {
        let l = Theme::Light.colors();
        assert_eq!(l.bg, rgb(0xE3E4E0), "light grey paper, not white");
        assert_eq!(l.fg, rgb(0x000000), "black text");
        assert!(
            ratio(l.dim, l.bg) >= 7.0,
            "outlines solid: {:.2}",
            ratio(l.dim, l.bg)
        );
    }

    #[test]
    fn colorblind_status_is_never_green_against_red() {
        assert_eq!(COLORBLIND.ok, rgb(0x56B4E9), "OK is blue");
        assert_eq!(COLORBLIND.alert, rgb(0xE8743B), "ALERT is vermillion");
    }
}
