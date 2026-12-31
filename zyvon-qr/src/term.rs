//! Showing the QR code in a terminal, as large as it goes: as a picture
//! where the terminal can show one (kitty, foot, wezterm, konsole, a text
//! console), out of block characters everywhere else.

use crate::fb::Fb;
use crate::picture::{BLACK, Picture};
use crate::qr::{self, Code, QUIET};
use crate::sys;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;

fn winsize(tty: &File) -> Option<libc::winsize> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } == 0;
    (ok && ws.ws_col > 0 && ws.ws_row > 0).then_some(ws)
}

/// Columns and rows.
pub fn size(tty: &File) -> Option<(i32, i32)> {
    winsize(tty).map(|w| (w.ws_col as i32, w.ws_row as i32))
}

/// The code as lines of text, two modules per character: black on white
/// whatever colours the terminal has.
pub fn half_blocks(code: &Code) -> Vec<String> {
    let n = code.size();
    (-QUIET..n + QUIET)
        .step_by(2)
        .map(|y| {
            let mut l = String::from("\x1b[38;5;16;48;5;231m");
            for x in -QUIET..n + QUIET {
                // Below the last row there is nothing: light.
                let lower = y + 1 < n + QUIET && code.dark(x, y + 1);
                l.push(match (code.dark(x, y), lower) {
                    (false, false) => ' ',
                    (true, false) => '\u{2580}',
                    (false, true) => '\u{2584}',
                    (true, true) => '\u{2588}',
                });
            }
            l + "\x1b[0m"
        })
        .collect()
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Shows {
    Kitty,
    Sixel,
    Blocks,
}

/// Ask the terminal what it can show. Every terminal answers the second
/// question (which one are you), so a terminal that knows no pictures
/// costs no waiting.
fn ask(tty: &File) -> Shows {
    let _raw = Raw::new(tty);
    let mut t = tty;
    let _ = t.write_all(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
    let mut got = Vec::new();
    let mut buf = [0u8; 256];
    let end = sys::uptime() + 0.6;
    while sys::uptime() < end {
        match t.read(&mut buf) {
            Ok(0) => {} // a tenth of a second without anything
            Ok(n) => {
                got.extend(&buf[..n]);
                if device_attributes(&got).is_some() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    decide(&got)
}

/// The numbers of "ESC [ ? 62 ; 4 ; 22 c".
fn device_attributes(got: &[u8]) -> Option<Vec<u32>> {
    let s = String::from_utf8_lossy(got);
    let from = s.find("\x1b[?")? + 3;
    let len = s[from..].find('c')?;
    Some(s[from..from + len].split(';').filter_map(|n| n.parse().ok()).collect())
}

fn decide(got: &[u8]) -> Shows {
    if String::from_utf8_lossy(got).contains("_Gi=31;OK") {
        Shows::Kitty
    } else if device_attributes(got).is_some_and(|a| a.iter().skip(1).any(|&n| n == 4)) {
        Shows::Sixel
    } else {
        Shows::Blocks
    }
}

/// Keys one by one and without echo while this exists.
pub struct Raw {
    fd: i32,
    old: Option<libc::termios>,
}

impl Raw {
    pub fn new(tty: &File) -> Raw {
        let fd = tty.as_raw_fd();
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut t) != 0 {
                return Raw { fd, old: None };
            }
            let old = t;
            t.c_iflag &= !(libc::ICRNL | libc::IXON | libc::INLCR | libc::IGNCR);
            t.c_iflag |= libc::IUTF8;
            t.c_oflag |= libc::OPOST | libc::ONLCR;
            t.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
            t.c_cc[libc::VMIN] = 0;
            t.c_cc[libc::VTIME] = 1;
            libc::tcsetattr(fd, libc::TCSANOW, &t);
            Raw { fd, old: Some(old) }
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(old) = &self.old {
            unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, old) };
        }
    }
}

/// kitty's protocol: a PNG in pieces of 4096 characters.
fn kitty(p: &Picture) -> String {
    let data = base64(&p.png());
    let mut out = String::new();
    let mut parts = data.as_bytes().chunks(4096).peekable();
    let mut first = true;
    while let Some(c) = parts.next() {
        let more = parts.peek().is_some() as u8;
        let head = if first { format!("a=T,f=100,q=2,m={more}") } else { format!("m={more}") };
        out += &format!("\x1b_G{head};{}\x1b\\", String::from_utf8_lossy(c));
        first = false;
    }
    out
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// DEC sixel: bands of six rows, each colour in one go.
fn sixel(p: &Picture) -> String {
    let mut out = format!("\x1bP0;1;0q\"1;1;{};{}#0;2;0;0;0#1;2;100;100;100", p.w, p.h);
    for top in (0..p.h).step_by(6) {
        for (n, dark) in [(0, true), (1, false)] {
            out += &format!("#{n}");
            let mut run = (0u8, 0u32);
            let flush = |out: &mut String, run: (u8, u32)| match run {
                (_, 0) => {}
                (c, n @ 1..=3) => (0..n).for_each(|_| out.push(c as char)),
                (c, n) => *out += &format!("!{n}{}", c as char),
            };
            for x in 0..p.w {
                let mut bits = 0u8;
                for i in 0..6.min(p.h - top) {
                    if (p.px[((top + i) * p.w + x) as usize] == BLACK) == dark {
                        bits |= 1 << i;
                    }
                }
                let c = bits + 63;
                if c == run.0 {
                    run.1 += 1;
                } else {
                    flush(&mut out, run);
                    run = (c, 1);
                }
            }
            flush(&mut out, run);
            out.push(if dark { '$' } else { '-' });
        }
    }
    out + "\x1b\\"
}

/// Show the code of a text on this terminal. `text` makes the content for a
/// number of bytes; `foot` is written under it.
pub fn show(text: &dyn Fn(usize) -> String, foot: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    let tty = sys::open_tty("/dev/tty").ok();
    let is_tty = unsafe { libc::isatty(1) } == 1;
    let foot_rows = foot.lines().count() as i32 + 1;
    let (Some(tty), true) = (tty, is_tty) else {
        // Into a file or a pipe: block characters of the full size.
        let v = qr::MAX_VERSION;
        for l in half_blocks(&Code::new(&text(qr::capacity(v)), v)) {
            writeln!(out, "{l}")?;
        }
        return writeln!(out, "{foot}");
    };
    let ws = winsize(&tty);
    let (cols, rows) = ws.map_or((80, 24), |w| (w.ws_col as i32, w.ws_row as i32));
    let free = (rows - foot_rows - 1).max(1);

    // On a text console: real pixels, on the screen itself.
    if let Some(vt) = console_number(&tty)
        && let Some(fb) = Fb::open(vt)
    {
        let (cell_w, cell_h) = (fb.w() / cols.max(1), fb.h() / rows.max(1));
        let side = (free * cell_h).min(fb.w()).min(fb.h() * 7 / 10);
        let v = qr::version_for(side, if fb.h() >= 1000 { 4 } else { 3 });
        let p = Picture::qr(&Code::new(&text(qr::capacity(v)), v), side / cell_h * cell_h);
        let lines = p.h / cell_h.max(1);
        // Clear, leave the rows free, write the foot, then draw into them:
        // nothing scrolls afterwards.
        write!(out, "\x1b[H\x1b[2J{}{foot}\r\n", "\r\n".repeat(lines as usize))?;
        out.flush()?;
        drain(&tty);
        return fb.draw(&p, cell_w, 0);
    }

    let shows = ask(&tty);
    let px = ws.filter(|w| w.ws_xpixel > 0 && w.ws_ypixel > 0);
    let cell_h = px.map_or(18, |w| w.ws_ypixel as i32 / rows);
    let cell_w = px.map_or(9, |w| w.ws_xpixel as i32 / cols);
    if shows != Shows::Blocks {
        let side = (free * cell_h).min((cols - 2) * cell_w).min(900);
        let v = qr::version_for(side, 3);
        let code = Code::new(&text(qr::capacity(v)), v);
        // Whole pixels per module, or the terminal shows it blurred.
        let n = code.size() + 2 * QUIET;
        let p = Picture::qr(&code, (side / n).max(1) * n);
        write!(out, "{}", if shows == Shows::Kitty { kitty(&p) } else { sixel(&p) })?;
        writeln!(out)?;
        return writeln!(out, "{foot}");
    }
    let v = qr::version_for((free * 2).min(cols), 1).max(3);
    for l in half_blocks(&Code::new(&text(qr::capacity(v)), v)) {
        writeln!(out, "{l}")?;
    }
    writeln!(out, "{foot}")
}

/// Wait until the console has written everything we sent it.
fn drain(tty: &File) {
    unsafe { libc::tcdrain(tty.as_raw_fd()) };
}

/// 3 for /dev/tty3 as this program's terminal; None in a terminal window or
/// over SSH.
pub fn console_number(tty: &File) -> Option<u32> {
    if !is_console(tty) {
        return None;
    }
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // state ppid pgrp session tty_nr, after the name in parentheses
    let nr: u32 = stat.rsplit_once(')')?.1.split_whitespace().nth(4)?.parse().ok()?;
    let (major, minor) = (nr >> 8 & 0xfff, nr & 0xff);
    (major == 4 && (1..64).contains(&minor)).then_some(minor)
}

/// The same for a file that was opened as /dev/ttyN.
pub fn console_number_of(tty: &File) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    let dev = tty.metadata().ok()?.rdev();
    let (major, minor) = (libc::major(dev), libc::minor(dev));
    (major == 4 && (1..64).contains(&minor) && is_console(tty)).then_some(minor)
}

/// KDGETMODE only works on a text console.
fn is_console(tty: &File) -> bool {
    let mut mode: libc::c_int = 0;
    unsafe { libc::ioctl(tty.as_raw_fd(), 0x4B3B as _, &mut mode) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_terminals_answer() {
        assert_eq!(decide(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;c"), Shows::Kitty);
        assert_eq!(decide(b"\x1b[?62;4;22c"), Shows::Sixel); // foot
        assert_eq!(decide(b"\x1b[?6c"), Shows::Blocks); // alacritty
        assert_eq!(decide(b"\x1b[?4;6c"), Shows::Blocks); // the first number is the model
        assert_eq!(decide(b""), Shows::Blocks);
    }

    #[test]
    fn base64_as_everywhere() {
        for (a, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }

    #[test]
    fn blocks_have_the_border_and_the_right_size() {
        let c = Code::new("x", 4);
        let l = half_blocks(&c);
        let n = c.size() + 8;
        assert_eq!(l.len() as i32, (n + 1) / 2);
        let plain = |s: &str| s.trim_start_matches("\x1b[38;5;16;48;5;231m").trim_end_matches("\x1b[0m").to_string();
        assert!(plain(&l[0]).chars().all(|c| c == ' '));
        assert!(l.iter().all(|s| plain(s).chars().count() as i32 == n));
        assert!(plain(&l[2]).starts_with("    \u{2588}\u{2580}"));
    }

    #[test]
    fn sixels_cover_the_picture() {
        let mut p = Picture::new(8, 7, 0xffffff);
        p.rect(0, 0, 4, 7, BLACK);
        let s = sixel(&p);
        assert!(s.starts_with("\x1bP") && s.ends_with("\x1b\\"));
        // first band: 4 columns all black, then 4 empty; then the white part
        assert!(s.contains("#0!4~!4?$#1!4?!4~-"), "{s:?}");
        // second band has one row
        assert!(s.contains("#0!4@!4?$#1!4?!4@-"), "{s:?}");
    }
}
