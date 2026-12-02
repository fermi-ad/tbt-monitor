//! Text in images: DejaVu Sans Mono (assets/fonts, its license beside it)
//! rasterized by fontdue, glyphs cached by character and size.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use fontdue::{Font, FontSettings, Metrics};

static TTF: &[u8] = include_bytes!("../assets/fonts/DejaVuSansMono.ttf");

fn font() -> &'static Font {
    static F: OnceLock<Font> = OnceLock::new();
    F.get_or_init(|| Font::from_bytes(TTF, FontSettings::default()).expect("embedded font"))
}

type Glyph = (Metrics, Vec<u8>);

fn cache() -> &'static Mutex<HashMap<(char, u32), std::sync::Arc<Glyph>>> {
    type Cache = Mutex<HashMap<(char, u32), std::sync::Arc<Glyph>>>;
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A glyph's metrics and coverage at `px` (tenths of a pixel kept).
pub fn glyph(c: char, px: f32) -> std::sync::Arc<Glyph> {
    let key = (c, (px * 10.0).round() as u32);
    let mut m = cache().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 4096 {
        m.clear();
    }
    m.entry(key)
        .or_insert_with(|| std::sync::Arc::new(font().rasterize(c, px)))
        .clone()
}

/// The distance from the top of a line to its baseline at `px`.
pub fn ascent(px: f32) -> f32 {
    font()
        .horizontal_line_metrics(px)
        .map(|m| m.ascent)
        .unwrap_or(px * 0.8)
}

/// A monospace advance at `px`.
pub fn advance(px: f32) -> f32 {
    font().metrics('0', px).advance_width
}

/// The width of `s` at `px`.
pub fn width(s: &str, px: f32) -> f32 {
    s.chars().count() as f32 * advance(px)
}
