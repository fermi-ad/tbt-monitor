//! A screenshot of the whole screen as the terminal shows it: the cells'
//! backgrounds and text (DejaVu Sans Mono) with the frame's images under
//! them, as one PNG. Export PNG writes it; `--png` writes one at the end of
//! a snapshot.
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::paint::{rgb_of, Align, Canvas, Rgba};
use tui_theme as theme;

/// The screen in `buf` with `images` placed, cells `cell` pixels, in
/// tui-theme's colors: what a see-through picture shows is the terminal's
/// background, which plot-tui sets to the theme's while pictures are on.
pub fn compose(buf: &Buffer, images: &[super::Placed], cell: (u32, u32)) -> Option<Pixmap> {
    compose_on(buf, images, cell, rgb_of(theme::bg()), theme::fg())
}

/// As [`compose`], on the background `bg` (the terminal's, say, from
/// `caps().bg`) with `fg` for text of the default color: for an app whose
/// screens keep their own colors (bpm-hub-tui).
pub fn compose_on(
    buf: &Buffer,
    images: &[super::Placed],
    cell: (u32, u32),
    bg: (u8, u8, u8),
    fg: Color,
) -> Option<Pixmap> {
    let (cw, ch) = cell;
    let a = buf.area;
    let mut c = Canvas::new(u32::from(a.width) * cw, u32::from(a.height) * ch)?;
    c.fill(Rgba(bg.0, bg.1, bg.2, 0xFF));
    for p in images {
        let sx = p.w as f32 / p.pm.width().max(1) as f32;
        let sy = p.h as f32 / p.pm.height().max(1) as f32;
        c.pm.draw_pixmap(
            0,
            0,
            p.pm.as_ref(),
            &PixmapPaint::default(),
            Transform::from_row(
                sx,
                0.0,
                0.0,
                sy,
                p.x as f32 - (u32::from(a.x) * cw) as f32,
                p.y as f32 - (u32::from(a.y) * ch) as f32,
            ),
            None,
        );
    }
    let px = ch as f32 * 0.74;
    let fg_default = fg;
    for y in 0..a.height {
        for x in 0..a.width {
            let cell = &buf[(a.x + x, a.y + y)];
            let (x0, y0) = ((u32::from(x) * cw) as f32, (u32::from(y) * ch) as f32);
            let (cwf, chf) = (cw as f32, ch as f32);
            if cell.bg != Color::Reset {
                c.rect(x0, y0, cwf, chf, Rgba::of(cell.bg, 1.0));
            }
            let fg = if cell.fg == Color::Reset {
                fg_default
            } else {
                cell.fg
            };
            let col = {
                let (r, g, b) = rgb_of(fg);
                Rgba(r, g, b, 255)
            };
            match cell.symbol() {
                " " | "" => {}
                "▀" => c.rect(x0, y0, cwf, chf / 2.0, col),
                "▄" => c.rect(x0, y0 + chf / 2.0, cwf, chf / 2.0, col),
                "█" => c.rect(x0, y0, cwf, chf, col),
                s => {
                    let ch0 = s.chars().next().unwrap_or(' ');
                    if ('\u{2800}'..='\u{28FF}').contains(&ch0) {
                        braille(&mut c, x0, y0, cwf, chf, ch0, col);
                    } else {
                        c.text(x0, y0 + (chf - px * 1.17) / 2.0, px, col, s, Align::Left);
                    }
                }
            }
        }
    }
    Some(c.pm)
}

/// A braille cell's dots (the font's braille is too faint at this size).
fn braille(c: &mut Canvas, x: f32, y: f32, w: f32, h: f32, ch: char, col: Rgba) {
    let bits = ch as u32 - 0x2800;
    // Dot n (1..8) at (column, row).
    let at = [
        (0, 0),
        (0, 1),
        (0, 2),
        (1, 0),
        (1, 1),
        (1, 2),
        (0, 3),
        (1, 3),
    ];
    let r = (w.min(h / 2.0) * 0.16).max(0.8);
    for (i, (cx, cy)) in at.iter().enumerate() {
        if bits & (1 << i) != 0 {
            let px = x + w * (0.3 + 0.4 * *cx as f32);
            let py = y + h * (0.14 + 0.24 * *cy as f32);
            c.dot(px, py, r, col);
        }
    }
}

/// `pm` as a PNG file's bytes (for the clipboard, say); empty if it cannot
/// be encoded.
pub fn png_bytes(pm: &Pixmap) -> Vec<u8> {
    pm.encode_png().unwrap_or_default()
}

/// Write a screenshot to `path`.
pub fn save(
    buf: &Buffer,
    images: &[super::Placed],
    cell: (u32, u32),
    path: &std::path::Path,
) -> Result<(), String> {
    let pm = compose(buf, images, cell).ok_or("nothing to draw")?;
    pm.save_png(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    #[test]
    fn a_screen_composes_text_backgrounds_and_images() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
        buf[(0, 0)]
            .set_symbol("A")
            .set_fg(Color::Rgb(255, 255, 255));
        buf[(1, 0)].set_symbol(" ").set_bg(Color::Rgb(0, 0, 255));
        buf[(2, 1)].set_symbol("⣿");
        let mut img = Pixmap::new(10, 20).unwrap();
        img.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        let placed = super::super::Placed {
            x: 30,
            y: 20,
            w: 10,
            h: 20,
            pm: img,
        };
        let pm = compose(&buf, &[placed], (10, 20)).unwrap();
        assert_eq!((pm.width(), pm.height()), (40, 40));
        assert_eq!(pm.pixel(15, 10).unwrap().blue(), 255);
        assert_eq!(pm.pixel(35, 30).unwrap().green(), 255);
    }

    #[test]
    fn an_app_gives_its_own_background_and_text_color() {
        // bpm-hub-tui's screens: the terminal's background (OSC 11) and their
        // own default text color, not tui-theme's.
        let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
        buf[(1, 0)].set_symbol("█");
        let pm = compose_on(&buf, &[], (10, 20), (1, 2, 3), Color::Rgb(200, 100, 50)).unwrap();
        let empty = pm.pixel(5, 10).unwrap();
        assert_eq!((empty.red(), empty.green(), empty.blue()), (1, 2, 3));
        let text = pm.pixel(15, 10).unwrap();
        assert_eq!((text.red(), text.green(), text.blue()), (200, 100, 50));
    }

    #[test]
    fn png_bytes_are_a_png_of_the_picture() {
        let mut pm = Pixmap::new(3, 2).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(9, 8, 7, 255));
        let b = png_bytes(&pm);
        assert!(b.starts_with(b"\x89PNG\r\n\x1a\n"));
        let back = Pixmap::decode_png(&b).unwrap();
        assert_eq!((back.width(), back.height()), (3, 2));
        assert_eq!(back.pixel(2, 1).unwrap().red(), 9);
    }
}
