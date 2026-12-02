//! The kitty graphics protocol, as far as plot-tui uses it: transmit an
//! RGBA image (zlib, base64, 4096-byte chunks) and place it over a cell
//! rectangle in one command, delete an image, delete them all.
//! <https://sw.kovidgoyal.net/kitty/graphics-protocol/>
use std::io::{self, Write};

use base64::Engine;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use ratatui::layout::Rect;
use tiny_skia::Pixmap;

/// Ids plot-tui uses start here, clear of small ids other programs pick.
pub const FIRST_ID: u32 = 0x00A1_0000;
/// Under this z, an image is drawn below cells that have a background
/// color of their own (kitty: INT32_MIN / 2).
pub const BELOW_BACKGROUNDS: i32 = -1_073_741_824;
/// The z every plot-tui image uses.
pub const Z: i32 = BELOW_BACKGROUNDS - 1;
const CHUNK: usize = 4096;

/// An image on the terminal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    pub id: u32,
    pub hash: u64,
    pub rect: Rect,
}

/// Straight-alpha RGBA bytes of a (premultiplied) pixmap.
pub fn rgba(pm: &Pixmap) -> Vec<u8> {
    let mut out = Vec::with_capacity(pm.data().len());
    for p in pm.pixels() {
        let c = p.demultiply();
        out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    out
}

/// Under every whole-cell image: scrolling strips (overlays sit on them).
pub const Z_STRIPS: i32 = Z - 1;

/// Where a keyed image goes: its top-left cell, a pixel offset inside that
/// cell (each under the cell's size), and the part of the image shown
/// (x, y, w, h), at its own pixel size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub cell: (u16, u16),
    pub off: (u32, u32),
    pub crop: (u32, u32, u32, u32),
    /// Under the strips (ghosts: earlier traces in grey), not among them.
    pub under: bool,
    /// Over every whole-cell image (the pointer's cursor on a plot).
    pub over: bool,
}

impl Spot {
    fn z(&self) -> i32 {
        if self.over {
            Z + 1
        } else if self.under {
            Z_STRIPS - 1
        } else {
            Z_STRIPS
        }
    }
}

/// How an image's pixels go over the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enc {
    /// zlib'd RGBA (`f=32,o=z`): any image.
    ZlibRgba,
    /// zlib'd RGB (`f=24,o=z`): opaque images.
    ZlibRgb,
    /// PNG of RGB (`f=100`): opaque images.
    Png,
}

/// Every pixel opaque.
pub fn opaque(pm: &Pixmap) -> bool {
    pm.pixels().iter().all(|p| p.alpha() == 255)
}

/// `pm` encoded as `enc` (zlib level 3: within 2% of level 6 in size, about
/// twice as fast): the bytes, the `f=` value, and whether `o=z`.
/// RGB and PNG drop alpha: only for opaque images.
pub fn encode(pm: &Pixmap, enc: Enc) -> (Vec<u8>, u8, bool) {
    encode_level(pm, enc, 3)
}

/// [`encode`] at zlib `level` (0–9).
pub fn encode_level(pm: &Pixmap, enc: Enc, level: u32) -> (Vec<u8>, u8, bool) {
    let zlib = |raw: &[u8]| {
        let mut z = ZlibEncoder::new(Vec::new(), Compression::new(level));
        let _ = z.write_all(raw);
        z.finish().unwrap_or_default()
    };
    let rgb = || -> Vec<u8> {
        pm.data()
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect()
    };
    match enc {
        Enc::ZlibRgba => (zlib(&rgba(pm)), 32, true),
        Enc::ZlibRgb => (zlib(&rgb()), 24, true),
        Enc::Png => {
            let mut out = Vec::new();
            {
                let mut e = png::Encoder::new(&mut out, pm.width(), pm.height());
                e.set_color(png::ColorType::Rgb);
                e.set_depth(png::BitDepth::Eight);
                e.set_compression(png::Compression::Default);
                e.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
                if let Ok(mut w) = e.write_header() {
                    let _ = w.write_image_data(&rgb());
                }
            }
            (out, 100, false)
        }
    }
}

/// An image ready to send: packed and in base64.
pub struct Packed {
    pub b64: String,
    /// The `f=` value, and whether `o=z`.
    pub f: u8,
    pub z: bool,
    pub enc: Enc,
    /// The packed size, before base64.
    pub len: usize,
    /// The image's size in pixels.
    pub size: (u32, u32),
}

/// Raw bytes a piece holds at least when an image is deflated in pieces.
const PIECE: usize = 128 * 1024;

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 bytes are the most that cannot overflow before a reduction.
    for part in data.chunks(5552) {
        for &v in part {
            a += u32::from(v);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// The Adler-32 of two runs joined, from each run's own (zlib's
/// `adler32_combine`); `len2` is the second run's length.
fn adler_join(a1: u32, a2: u32, len2: usize) -> u32 {
    const BASE: u32 = 65521;
    let rem = (len2 % BASE as usize) as u32;
    let mut s1 = a1 & 0xffff;
    let mut s2 = (rem * s1) % BASE;
    s1 += (a2 & 0xffff) + BASE - 1;
    s2 += ((a1 >> 16) & 0xffff) + ((a2 >> 16) & 0xffff) + BASE - rem;
    if s1 >= BASE {
        s1 -= BASE;
    }
    if s1 >= BASE {
        s1 -= BASE;
    }
    if s2 >= BASE << 1 {
        s2 -= BASE << 1;
    }
    if s2 >= BASE {
        s2 -= BASE;
    }
    s1 | (s2 << 16)
}

/// `raw` as deflate blocks without a zlib wrapper. A piece that is not the
/// `last` ends on a byte boundary (a sync flush), so pieces deflated apart
/// join into one stream.
fn deflate_piece(raw: &[u8], level: u32, last: bool) -> Vec<u8> {
    use flate2::{Compress, FlushCompress, Status};
    let mut c = Compress::new(Compression::new(level), false);
    let mut out = Vec::with_capacity(raw.len() / 3 + 1024);
    let flush = if last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    loop {
        let at = c.total_in() as usize;
        let Ok(st) = c.compress_vec(&raw[at..], &mut out, flush) else {
            break;
        };
        let all_in = c.total_in() as usize == raw.len();
        if st == Status::StreamEnd || (!last && all_in && out.len() < out.capacity()) {
            break;
        }
        if out.len() == out.capacity() {
            out.reserve(raw.len() / 4 + 1024);
        }
    }
    out
}

/// The pixels `[a, b)` of `pm` as RGB (opaque images) or straight RGBA.
fn raw_of(pm: &Pixmap, a: usize, b: usize, rgb: bool) -> Vec<u8> {
    let px = &pm.pixels()[a..b];
    let mut out = Vec::with_capacity(px.len() * if rgb { 3 } else { 4 });
    if rgb {
        for p in px {
            out.extend_from_slice(&[p.red(), p.green(), p.blue()]);
        }
    } else {
        for p in px {
            let c = p.demultiply();
            out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    out
}

/// `pm` as one zlib stream (RGB when `rgb`, else RGBA), its pixels
/// converted and deflated in pieces on `n` threads at most. Any inflater
/// reads it as it reads a stream made in one go; it is a little larger,
/// each piece starting without the one before to refer to.
pub fn zlib_pieces(pm: &Pixmap, rgb: bool, level: u32, n: usize) -> Vec<u8> {
    let bpp = if rgb { 3 } else { 4 };
    let px = pm.pixels().len();
    let pieces = n.min(px * bpp / PIECE).max(1);
    let per = px.div_ceil(pieces);
    let parts = super::par::map_n(n, pieces, |i| {
        let (a, b) = ((i * per).min(px), ((i + 1) * per).min(px));
        let raw = raw_of(pm, a, b, rgb);
        (
            deflate_piece(&raw, level, i + 1 == pieces),
            adler32(&raw),
            raw.len(),
        )
    });
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum::<usize>() + 6);
    // CMF and FLG: deflate, a 32 KiB window, the default level.
    out.extend_from_slice(&[0x78, 0x9c]);
    let mut sum = 1u32;
    for (z, a, len) in &parts {
        out.extend_from_slice(z);
        sum = adler_join(sum, *a, *len);
    }
    out.extend_from_slice(&sum.to_be_bytes());
    out
}

/// `pm` packed for sending on `n` threads at most: zlib'd RGB when every
/// pixel is opaque, else zlib'd RGBA.
pub fn pack(pm: &Pixmap, n: usize) -> Packed {
    let enc = if opaque(pm) {
        Enc::ZlibRgb
    } else {
        Enc::ZlibRgba
    };
    pack_as(pm, enc, n)
}

/// `pm` packed as `enc` on `n` threads at most.
pub fn pack_as(pm: &Pixmap, enc: Enc, n: usize) -> Packed {
    let (packed, f, z) = match enc {
        Enc::Png => encode(pm, enc),
        Enc::ZlibRgb => (zlib_pieces(pm, true, 3, n), 24, true),
        Enc::ZlibRgba => (zlib_pieces(pm, false, 3, n), 32, true),
    };
    Packed {
        len: packed.len(),
        b64: base64::engine::general_purpose::STANDARD.encode(packed),
        f,
        z,
        enc,
        size: (pm.width(), pm.height()),
    }
}

/// A packed image sent in chunks after `header` (the keys of the first
/// command, without `m=` and the format keys), the cursor at `cell` first.
fn send(out: &mut impl Write, cell: (u16, u16), header: &str, p: &Packed) -> io::Result<usize> {
    let header = header.replacen(
        "f=32,o=z,",
        &if p.z {
            format!("f={},o=z,", p.f)
        } else {
            format!("f={},", p.f)
        },
        1,
    );
    let bytes = p.b64.as_bytes();
    write!(out, "\x1b[{};{}H", cell.1 + 1, cell.0 + 1)?;
    let n = bytes.len().div_ceil(CHUNK).max(1);
    for (i, chunk) in bytes
        .chunks(CHUNK)
        .chain(std::iter::once(&[][..]))
        .take(n)
        .enumerate()
    {
        let more = u8::from(i + 1 < n);
        if i == 0 {
            write!(out, "\x1b_G{header},m={more};")?;
        } else {
            write!(out, "\x1b_Gm={more};")?;
        }
        out.write_all(chunk)?;
        out.write_all(b"\x1b\\")?;
    }
    Ok(p.len)
}

/// Transmit `pm` as image `id` and place it over `rect` (scaled to fill
/// it), without moving the cursor and with every reply suppressed.
pub fn transmit(out: &mut impl Write, id: u32, rect: Rect, pm: &Pixmap) -> io::Result<()> {
    transmit_enc(out, id, rect, pm, Enc::ZlibRgba).map(|_| ())
}

/// [`transmit`] as `enc`; the encoded size.
pub fn transmit_enc(
    out: &mut impl Write,
    id: u32,
    rect: Rect,
    pm: &Pixmap,
    enc: Enc,
) -> io::Result<usize> {
    transmit_packed(out, id, rect, &pack_as(pm, enc, 1))
}

/// Transmit a packed image as `id` and place it over `rect`.
pub fn transmit_packed(out: &mut impl Write, id: u32, rect: Rect, p: &Packed) -> io::Result<usize> {
    let header = format!(
        "a=T,f=32,o=z,s={},v={},i={id},p=1,c={},r={},C=1,q=2,z={Z}",
        p.size.0, p.size.1, rect.width, rect.height
    );
    send(out, (rect.x, rect.y), &header, p)
}

fn spot_keys(at: &Spot) -> String {
    let (x, y, w, h) = at.crop;
    format!("x={x},y={y},w={w},h={h},X={},Y={}", at.off.0, at.off.1)
}

/// Transmit `pm` as image `id` and place it at `at`, at its own size; the
/// encoded size.
pub fn transmit_at(
    out: &mut impl Write,
    id: u32,
    at: &Spot,
    pm: &Pixmap,
    enc: Enc,
) -> io::Result<usize> {
    transmit_at_packed(out, id, at, &pack_as(pm, enc, 1))
}

/// Transmit a packed image as `id` and place it at `at`, at its own size.
pub fn transmit_at_packed(
    out: &mut impl Write,
    id: u32,
    at: &Spot,
    p: &Packed,
) -> io::Result<usize> {
    let header = format!(
        "a=T,f=32,o=z,s={},v={},i={id},p=1,{},C=1,q=2,z={}",
        p.size.0,
        p.size.1,
        spot_keys(at),
        at.z()
    );
    send(out, at.cell, &header, p)
}

/// Move image `id` (already sent) to `at`: its placement is replaced.
pub fn place(out: &mut impl Write, id: u32, at: &Spot) -> io::Result<()> {
    write!(
        out,
        "\x1b[{};{}H\x1b_Ga=p,i={id},p=1,{},C=1,q=2,z={}\x1b\\",
        at.cell.1 + 1,
        at.cell.0 + 1,
        spot_keys(at),
        at.z()
    )
}

/// Delete image `id` and free its data.
pub fn delete(out: &mut impl Write, id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// Delete every image.
pub fn delete_all(out: &mut impl Write) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=A,q=2\x1b\\")
}

/// The query that tells whether a terminal speaks the protocol: a 1×1
/// image it should answer `OK` to (id 31), sent before a DA1 request so
/// a terminal that ignores it still answers something.
pub const QUERY: &str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";

/// What the terminal answered to [`QUERY`], `CSI 16 t` (cell size) and
/// `CSI 14 t` (window size), in `reply`: (kitty graphics, cell size).
pub fn parse_replies(reply: &[u8], cols: u16, rows: u16) -> (bool, Option<(u32, u32)>) {
    let s = String::from_utf8_lossy(reply);
    let kitty = s.contains("\x1b_Gi=31;OK");
    let csi = |code: &str| -> Option<(u32, u32)> {
        let start = s.find(&format!("\x1b[{code};"))?;
        let rest = &s[start + 2 + code.len() + 1..];
        let end = rest.find('t')?;
        let (h, w) = rest[..end].split_once(';')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    };
    let cell = csi("6").or_else(|| {
        let (w, h) = csi("4")?;
        (cols > 0 && rows > 0).then(|| (w / u32::from(cols), h / u32::from(rows)))
    });
    (kitty, cell.filter(|c| c.0 > 0 && c.1 > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        for (i, p) in pm.data_mut().chunks_mut(4).enumerate() {
            let (x, y) = (i as u32 % w, i as u32 / w);
            p.copy_from_slice(&[(x * 7) as u8, (y * 5) as u8, ((x ^ y) * 3) as u8, 255]);
        }
        pm
    }

    #[test]
    fn png_and_rgb_decode_to_the_same_pixels() {
        use std::io::Read;
        let pm = gradient(61, 23);
        let (png, f, z) = encode(&pm, Enc::Png);
        assert_eq!((f, z), (100, false));
        let back = Pixmap::decode_png(&png).unwrap();
        assert_eq!(back.data(), pm.data());
        let (rgb, f, z) = encode(&pm, Enc::ZlibRgb);
        assert_eq!((f, z), (24, true));
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&rgb[..])
            .read_to_end(&mut raw)
            .unwrap();
        let want: Vec<u8> = pm
            .data()
            .chunks(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        assert_eq!(raw, want);
        let (_, f, z) = encode(&pm, Enc::ZlibRgba);
        assert_eq!((f, z), (32, true));
    }

    fn noise(w: u32, h: u32, alpha: bool) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for p in pm.data_mut().chunks_mut(4) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Half noise, half runs, so pieces have something to pack.
            let v = if x & 8 == 0 { (x >> 24) as u8 } else { 40 };
            let a = if alpha { 128 } else { 255 };
            // Premultiplied: no channel above alpha.
            p.copy_from_slice(&[v.min(a), (v / 2).min(a), (v / 3).min(a), a]);
        }
        pm
    }

    fn inflate(z: &[u8]) -> Vec<u8> {
        use std::io::Read;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(z)
            .read_to_end(&mut raw)
            .expect("a whole zlib stream, checksum and all");
        raw
    }

    #[test]
    fn pieces_deflated_apart_inflate_as_one_stream() {
        let pm = noise(640, 480, false);
        let want = raw_of(&pm, 0, 640 * 480, true);
        let one = zlib_pieces(&pm, true, 3, 1);
        assert_eq!(inflate(&one), want);
        for n in [2, 3, 4, 8] {
            let z = zlib_pieces(&pm, true, 3, n);
            assert_eq!(inflate(&z), want, "{n} pieces");
            // Each piece starts cold: a little larger, not much.
            assert!(
                z.len() < one.len() + one.len() / 20 + 64,
                "{n}: {}",
                z.len()
            );
        }
        // RGBA keeps straight alpha.
        let pm = noise(400, 300, true);
        assert_eq!(
            inflate(&zlib_pieces(&pm, false, 3, 4)),
            rgba(&pm),
            "RGBA in pieces"
        );
        // Too small to split: one piece, however many threads.
        let small = noise(20, 20, false);
        assert_eq!(
            zlib_pieces(&small, true, 3, 8),
            zlib_pieces(&small, true, 3, 1)
        );
    }

    #[test]
    fn checksums_join_as_if_summed_in_one_go() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i * 31 % 251) as u8).collect();
        for cut in [0, 1, 5552, 65521, 100_000, 200_000] {
            let (a, b) = data.split_at(cut);
            assert_eq!(
                adler_join(adler32(a), adler32(b), b.len()),
                adler32(&data),
                "cut at {cut}"
            );
        }
        // The value zlib documents for "Wikipedia".
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn packing_picks_rgb_for_opaque_images_only() {
        let p = pack(&noise(30, 20, false), 4);
        assert_eq!(
            (p.f, p.z, p.enc, p.size),
            (24, true, Enc::ZlibRgb, (30, 20))
        );
        let p = pack(&noise(30, 20, true), 4);
        assert_eq!((p.f, p.enc), (32, Enc::ZlibRgba));
    }

    #[test]
    fn a_big_image_goes_in_chunks_with_one_header() {
        let mut pm = Pixmap::new(300, 200).unwrap();
        // Noise so it does not compress to one chunk.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for p in pm.data_mut().iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *p = (x >> 24) as u8;
        }
        let mut out = Vec::new();
        transmit(&mut out, 7, Rect::new(4, 2, 30, 10), &pm).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with(
            "\x1b[3;5H\x1b_Ga=T,f=32,o=z,s=300,v=200,i=7,p=1,c=30,r=10,C=1,q=2,z=-1073741825,m=1;"
        ));
        assert!(s.matches("\x1b_G").count() > 2);
        assert!(s.ends_with("\x1b\\"));
        assert_eq!(s.matches("m=0;").count(), 1);
        // Each chunk is at most 4096 base64 bytes.
        for part in s.split("\x1b_G").skip(1) {
            let body = part.split_once(';').unwrap().1.trim_end_matches("\x1b\\");
            assert!(body.len() <= CHUNK);
        }
    }

    #[test]
    fn replies_give_support_and_the_cell_size() {
        let r = b"\x1b_Gi=31;OK\x1b\\\x1b[6;22;11t\x1b[?62;22c";
        assert_eq!(parse_replies(r, 80, 24), (true, Some((11, 22))));
        let r = b"\x1b[4;480;800t\x1b[?1;2c";
        assert_eq!(parse_replies(r, 80, 24), (false, Some((10, 20))));
        assert_eq!(parse_replies(b"\x1b[?1;2c", 80, 24), (false, None));
    }
}
