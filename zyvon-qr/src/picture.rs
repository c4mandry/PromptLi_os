//! Pictures: a block of pixels, and what the boot screen shows in it.

use crate::qr::{Code, QUIET};

pub const BLACK: u32 = 0x000000;
pub const WHITE: u32 = 0xffffff;
const PINK: u32 = 0xd70a53;
const LOGO_WHITE: u32 = 0xfbfaf7;

/// The zyvon Z (tools/branding/zyvon-logo.svg without its background):
/// x, y, width, height on a 12 by 12 grid.
const LOGO: [(i32, i32, i32, i32, u32); 8] = [
    (0, 0, 12, 2, LOGO_WHITE),
    (0, 2, 2, 3, LOGO_WHITE),
    (7, 2, 4, 2, PINK),
    (5, 4, 4, 2, PINK),
    (3, 6, 4, 2, PINK),
    (1, 8, 4, 2, PINK),
    (10, 7, 2, 3, LOGO_WHITE),
    (0, 10, 12, 2, LOGO_WHITE),
];
pub const LOGO_UNITS: i32 = 12;

/// 8 by 16 letters, ASCII 32 to 126 (from zyvon's console font).
static FONT: &[u8; 95 * 16] = include_bytes!("font8x16.bin");
pub const FONT_W: i32 = 8;
pub const FONT_H: i32 = 16;

pub struct Picture {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

impl Picture {
    pub fn new(w: i32, h: i32, color: u32) -> Picture {
        let (w, h) = (w.max(0), h.max(0));
        Picture { w, h, px: vec![color; (w * h) as usize] }
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let (x0, x1) = (x.clamp(0, self.w), (x + w).clamp(0, self.w));
        for row in y.clamp(0, self.h)..(y + h).clamp(0, self.h) {
            let at = (row * self.w) as usize;
            self.px[at + x0 as usize..at + x1 as usize].fill(color);
        }
    }

    /// The Z, `unit` pixels per grid step.
    pub fn logo(unit: i32) -> Picture {
        let mut p = Picture::new(LOGO_UNITS * unit, LOGO_UNITS * unit, BLACK);
        for (x, y, w, h, c) in LOGO {
            p.rect(x * unit, y * unit, w * unit, h * unit, c);
        }
        p
    }

    /// The code in a white square of `side` pixels: whole pixels per module,
    /// what is left over makes the border wider.
    pub fn qr(code: &Code, side: i32) -> Picture {
        let n = code.size();
        let scale = (side / (n + 2 * QUIET)).max(1);
        let side = side.max(scale * (n + 2 * QUIET));
        let mut p = Picture::new(side, side, WHITE);
        let start = (side - n * scale) / 2;
        for y in 0..n {
            for x in 0..n {
                if code.dark(x, y) {
                    p.rect(start + x * scale, start + y * scale, scale, scale, BLACK);
                }
            }
        }
        p
    }

    /// One line of text, `scale` times the size of the 8 by 16 letters.
    pub fn text(s: &str, scale: i32, color: u32) -> Picture {
        let mut p = Picture::new(s.chars().count() as i32 * FONT_W * scale, FONT_H * scale, BLACK);
        for (i, c) in s.chars().enumerate() {
            let c = if (' '..='~').contains(&c) { c as usize - 32 } else { '?' as usize - 32 };
            for row in 0..FONT_H {
                let bits = FONT[c * 16 + row as usize];
                for col in 0..FONT_W {
                    if bits & (0x80 >> col) != 0 {
                        p.rect((i as i32 * FONT_W + col) * scale, row * scale, scale, scale, color);
                    }
                }
            }
        }
        p
    }

    /// As a PNG file with one bit per pixel (black and white only): what a
    /// terminal that shows pictures gets.
    pub fn png(&self) -> Vec<u8> {
        let mut raw = Vec::with_capacity(((self.w + 7) / 8 + 1) as usize * self.h as usize);
        for y in 0..self.h {
            raw.push(0); // no filter
            for x in (0..self.w).step_by(8) {
                let mut b = 0u8;
                for i in 0..8 {
                    if x + i < self.w && self.px[(y * self.w + x + i) as usize] != BLACK {
                        b |= 0x80 >> i;
                    }
                }
                raw.push(b);
            }
        }
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend((self.w as u32).to_be_bytes());
        ihdr.extend((self.h as u32).to_be_bytes());
        ihdr.extend([1, 0, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &zlib_stored(&raw));
        chunk(&mut out, b"IEND", b"");
        out
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let crc = crc32(&out[start..]);
    out.extend(crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// zlib data without compression (a code is 50 KB at most).
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(0xffff).peekable();
    while let Some(c) = chunks.next() {
        out.push(chunks.peek().is_none() as u8);
        out.extend((c.len() as u16).to_le_bytes());
        out.extend((!(c.len() as u16)).to_le_bytes());
        out.extend(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &d in data {
        a = (a + d as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let z = zlib_stored(b"Wikipedia");
        assert_eq!(&z[z.len() - 4..], &0x11e6_0398u32.to_be_bytes());
    }

    #[test]
    fn the_logo_is_the_z() {
        let p = Picture::logo(1);
        assert_eq!((p.w, p.h), (12, 12));
        assert_eq!(p.px[0], LOGO_WHITE); // top bar
        assert_eq!(p.px[(11 * 12) as usize], LOGO_WHITE); // bottom bar
        assert_eq!(p.px[(8 * 12 + 1) as usize], PINK); // the stroke
        assert_eq!(p.px[(5 * 12 + 1) as usize], BLACK);
    }

    #[test]
    fn a_code_has_its_white_border() {
        let c = Code::new("hello", 5);
        let p = Picture::qr(&c, 400);
        assert_eq!((p.w, p.h), (400, 400));
        let scale = 400 / (c.size() + 8);
        let start = (400 - c.size() * scale) / 2;
        assert!(start >= 4 * scale);
        assert_eq!(p.px[(start * 400 + start) as usize], BLACK); // the corner of the finder
        assert_eq!(p.px[((start - 1) * 400 + start) as usize], WHITE);
        // too small a square grows: a module is never less than a pixel
        assert_eq!(Picture::qr(&c, 5).w, c.size() + 8);
    }

    #[test]
    fn letters() {
        let p = Picture::text("I", 2, WHITE);
        assert_eq!((p.w, p.h), (16, 32));
        assert!(p.px.contains(&WHITE));
        assert!(!Picture::text(" ", 1, WHITE).px.contains(&WHITE));
    }
}
