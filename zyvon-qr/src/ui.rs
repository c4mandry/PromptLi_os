//! A box with a list to choose from on the text console: arrows, digits,
//! Enter, Esc. The QR code stands in the top right corner of the screen.

use crate::fb::Fb;
use crate::picture::{Picture, WHITE};
use crate::qr::{self, Code};
use crate::{sys, term};
use std::fs::File;
use std::io::{Read, Write};

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Escape,
    Backspace,
    Char(u8),
}

/// The keys in a piece of input. An escape sequence arrives in one piece on
/// a console, so a lone ESC is the Esc key.
pub fn keys(b: &[u8]) -> Vec<Key> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            0x1b if matches!(b.get(i + 1), Some(b'[' | b'O')) => {
                let mut j = i + 2;
                // The Linux console's F1 to F5 are ESC [ [ A to E.
                if b.get(j) == Some(&b'[') {
                    i = j + 2;
                    continue;
                }
                while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
                    j += 1;
                }
                let num: String = b[i + 2..j].iter().take_while(|c| c.is_ascii_digit()).map(|&c| c as char).collect();
                out.extend(match (b.get(j), num.as_str()) {
                    (Some(b'A'), _) => Some(Key::Up),
                    (Some(b'B'), _) => Some(Key::Down),
                    (Some(b'H'), _) | (Some(b'~'), "1" | "7") => Some(Key::Home),
                    (Some(b'F'), _) | (Some(b'~'), "4" | "8") => Some(Key::End),
                    (Some(b'~'), "5") => Some(Key::PageUp),
                    (Some(b'~'), "6") => Some(Key::PageDown),
                    _ => None,
                });
                i = j + 1;
                continue;
            }
            0x1b => out.push(Key::Escape),
            b'\r' | b'\n' => out.push(Key::Enter),
            0x7f | 0x08 => out.push(Key::Backspace),
            c => out.push(Key::Char(c)),
        }
        i += 1;
    }
    out
}

/// Lines of at most `width` characters, broken at spaces.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let mut word: Vec<char> = word.chars().collect();
            if !line.is_empty() && line.chars().count() + 1 + word.len() > width {
                out.push(std::mem::take(&mut line));
            }
            while word.len() > width {
                let rest = word.split_off(width);
                out.push(word.iter().collect());
                word = rest;
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.extend(word);
        }
        out.push(line);
    }
    out
}

/// What the keyboard cursor stands on, the words around it, …
pub struct List<'a> {
    pub title: &'a str,
    pub intro: &'a [String],
    pub items: &'a [String],
    pub start: usize,
    /// Choose the first item after so many seconds without a key.
    pub countdown: Option<u32>,
    /// Esc goes back to where the user came from.
    pub back: bool,
}

pub struct Ui {
    pub tty: File,
    /// A real text console (not a serial line): colours and pixels.
    vt: Option<u32>,
    text: Box<dyn Fn(usize) -> String>,
    cols: i32,
    rows: i32,
    /// Where the code stands: x, y, side in pixels.
    code_at: Option<(i32, i32, i32)>,
}

/// The PC's screen; the serial line where there is none.
fn console() -> Option<File> {
    let first = if sys::has_screen() { "/dev/tty1" } else { "/dev/console" };
    [first, "/dev/console", "/dev/tty1"].iter().find_map(|p| sys::open_tty(p).ok())
}

impl Ui {
    /// `text` makes the content of the QR code for a number of bytes.
    pub fn open(text: Box<dyn Fn(usize) -> String>) -> Option<Ui> {
        let tty = console()?;
        let vt = term::console_number_of(&tty);
        let mut ui = Ui { tty, vt, text, cols: 80, rows: 25, code_at: None };
        ui.measure();
        Some(ui)
    }

    /// After a program had the console: its end hangs the line up.
    pub fn reopen(&mut self) {
        if let Some(t) = console() {
            self.tty = t;
        }
        self.measure();
    }

    fn measure(&mut self) -> bool {
        let new = term::size(&self.tty).filter(|&(c, r)| c >= 20 && r >= 8).unwrap_or((80, 25));
        let changed = new != (self.cols, self.rows);
        (self.cols, self.rows) = new;
        changed
    }

    pub fn put(&self, s: &str) {
        let _ = (&self.tty).write_all(s.as_bytes());
    }

    /// zyvon's pink instead of the console's magenta, as everywhere on
    /// zyvon's text consoles (zyvon-console-font).
    pub fn enter(&self) {
        if self.vt.is_some() {
            self.put("\x1b]P5d70a53\x1b]PDd70a53\x1b]P0000000");
        }
        self.put("\x1b[?25l\x1b[0m\x1b[H\x1b[2J\x1b[3J");
    }

    pub fn leave(&self) {
        self.put("\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[?25h");
    }

    /// Grey, for what matters less. In a PC's old text mode, with the
    /// letters that zyvon uses, dark grey is black: not there.
    fn dim(&self) -> &'static str {
        if self.vt.is_some_and(|v| Fb::open(v).is_none()) { "\x1b[0;37m" } else { "\x1b[0;37;2m" }
    }

    pub fn flush_input(&self) {
        use std::os::fd::AsRawFd;
        unsafe { libc::tcflush(self.tty.as_raw_fd(), libc::TCIFLUSH) };
    }

    /// Columns the code takes at the right edge, for this screen.
    fn plan_code(&mut self) -> i32 {
        self.code_at = None;
        let Some(fb) = self.vt.and_then(Fb::open) else { return 0 };
        let cell_w = (fb.w() / self.cols).max(1);
        let gap = fb.h() / 40;
        // The box needs 46 columns next to it.
        let side = (fb.h() / 2).min(fb.w() - 50 * cell_w - gap);
        if side < qr::modules(6) * 3 {
            return 0;
        }
        self.code_at = Some((fb.w() - side - gap, gap, side));
        (side + gap) / cell_w + 2
    }

    /// Draw the code, unless it is still there.
    fn draw_code(&self, always: bool) {
        let (Some((x, y, side)), Some(fb)) = (self.code_at, self.vt.and_then(Fb::open)) else { return };
        if sys::active_vt().map(u32::from) != self.vt || (!always && fb.is(x + 1, y + 1, WHITE)) {
            return;
        }
        let v = qr::version_for(side, if fb.h() >= 1000 { 4 } else { 3 });
        let code = Code::new(&(self.text)(qr::capacity(v)), v);
        let _ = fb.draw(&Picture::qr(&code, side), x, y);
    }

    /// Let the user choose; None is Esc.
    pub fn select(&mut self, l: &List) -> Option<usize> {
        let _raw = term::Raw::new(&self.tty);
        self.flush_input();
        let mut at = l.start.min(l.items.len().saturating_sub(1));
        let mut end = l.countdown.map(|s| sys::uptime() + s as f64);
        let mut left = 0;
        let mut full = true;
        let mut buf = [0u8; 64];
        loop {
            if self.measure() {
                full = true;
            }
            if let Some(e) = end {
                let now = (e - sys::uptime()).ceil() as i32;
                if now <= 0 {
                    return Some(0);
                }
                if now != left {
                    left = now;
                    self.draw(l, at, Some(left), false);
                }
            }
            if full {
                self.draw(l, at, end.map(|_| left), true);
                full = false;
            }
            self.draw_code(false);
            // A tenth of a second without a key, and we look around again.
            let n = (&self.tty).read(&mut buf).unwrap_or_else(|_| {
                sys::sleep_ms(200);
                0
            });
            if n == 0 {
                continue;
            }
            if end.take().is_some() {
                full = true;
            }
            for k in keys(&buf[..n]) {
                let last = l.items.len() - 1;
                match k {
                    Key::Up | Key::Char(b'k') => at = if at == 0 { last } else { at - 1 },
                    Key::Down | Key::Char(b'j') => at = if at == last { 0 } else { at + 1 },
                    Key::Home | Key::PageUp => at = 0,
                    Key::End | Key::PageDown => at = last,
                    Key::Enter => return Some(at),
                    Key::Escape => return None,
                    Key::Char(c @ b'1'..=b'9') if (c - b'1') as usize <= last => at = (c - b'1') as usize,
                    _ => {}
                }
            }
            if !full {
                self.draw(l, at, None, false);
            }
        }
    }

    fn draw(&mut self, l: &List, at: usize, left: Option<i32>, all: bool) {
        let taken = if all { self.plan_code() } else { self.taken() };
        let (w, x) = place(self.cols, taken);
        let inner = w - 4;
        let mut lines: Vec<String> = vec![String::new()];
        for i in l.intro {
            // (an empty line has nothing to wrap)
            lines.extend(if i.is_empty() { vec![String::new()] } else { wrap(i, inner) });
        }
        if !l.intro.is_empty() {
            lines.push(String::new());
        }
        let first_item = lines.len();
        lines.extend(l.items.iter().map(|i| i.chars().take(inner - 2).collect()));
        lines.push(String::new());
        lines.push(match left {
            Some(n) => format!("goes on by itself in {n} s, any key stops that"),
            None if l.back => "up/down: move    Enter: choose    Esc: back".to_string(),
            None => "up/down: move    Enter: choose".to_string(),
        });
        let h = lines.len() as i32 + 2;
        let y = ((self.rows - h) / 2).max(0);
        let mut out = String::new();
        if all {
            out += "\x1b[0m\x1b[2J";
        }
        let dim = self.dim();
        let title: String = l.title.chars().take(inner - 2).collect();
        let dash = "\u{2500}".repeat(w - 5 - title.chars().count());
        out += &format!("\x1b[{};{x}H\x1b[0;35m\u{250c}\u{2500} \x1b[1;37m{title}\x1b[0;35m {dash}\u{2510}", y + 1);
        for (i, t) in lines.iter().enumerate() {
            let item = i.checked_sub(first_item).filter(|&n| n < l.items.len());
            let pad = " ".repeat(inner.saturating_sub(t.chars().count() + if item.is_some() { 2 } else { 0 }));
            let body = match item {
                Some(n) if n == at => format!("\x1b[1;37;45m> {t}{pad}"),
                Some(_) => format!("\x1b[0;37m  {t}{pad}"),
                None if i == lines.len() - 1 => format!("{dim}{t}{pad}"),
                None => format!("\x1b[0;37m{t}{pad}"),
            };
            out += &format!("\x1b[{};{x}H\x1b[0;35m\u{2502}\x1b[0m {body}\x1b[0m \x1b[0;35m\u{2502}", y + 2 + i as i32);
        }
        let bottom = "\u{2500}".repeat(w - 2);
        out += &format!("\x1b[{};{x}H\u{2514}{bottom}\u{2518}\x1b[0m", y + h);
        self.put(&out);
        if all {
            // The console draws a moment later than we write.
            use std::os::fd::AsRawFd;
            unsafe { libc::tcdrain(self.tty.as_raw_fd()) };
            self.draw_code(true);
        }
    }

    fn taken(&self) -> i32 {
        let (Some((x, _, _)), Some(fb)) = (self.code_at, self.vt.and_then(Fb::open)) else { return 0 };
        self.cols - x / (fb.w() / self.cols).max(1) + 1
    }

    /// A long text to scroll through; any other key ends it.
    pub fn pager(&mut self, title: &str, text: &str) {
        let _raw = term::Raw::new(&self.tty);
        self.flush_input();
        let mut top = 0usize;
        let mut full = true;
        let mut buf = [0u8; 64];
        let mut lines = Vec::new();
        loop {
            if self.measure() || full {
                full = false;
                let width = self.cols as usize - 2;
                lines = text
                    .lines()
                    .flat_map(|l| {
                        let c: Vec<char> = l.chars().collect();
                        if c.is_empty() { vec![String::new()] } else { c.chunks(width).map(|p| p.iter().collect()).collect() }
                    })
                    .collect();
                self.draw_page(title, &lines, top);
            }
            let page = self.rows as usize - 3;
            let n = (&self.tty).read(&mut buf).unwrap_or_else(|_| {
                sys::sleep_ms(200);
                0
            });
            for k in keys(&buf[..n]) {
                let max = lines.len().saturating_sub(page);
                top = match k {
                    Key::Enter if top >= max => {
                        self.put("\x1b[0m\x1b[H\x1b[2J");
                        return;
                    }
                    Key::Up | Key::Char(b'k') => top.saturating_sub(1),
                    Key::Down | Key::Char(b'j') | Key::Enter => (top + 1).min(max),
                    Key::PageUp | Key::Char(b'b') => top.saturating_sub(page),
                    Key::PageDown | Key::Char(b' ') => (top + page).min(max),
                    Key::Home => 0,
                    Key::End => max,
                    _ => {
                        self.put("\x1b[0m\x1b[H\x1b[2J");
                        return;
                    }
                };
                self.draw_page(title, &lines, top);
            }
        }
    }

    fn draw_page(&self, title: &str, lines: &[String], top: usize) {
        let page = self.rows as usize - 3;
        let mut out = format!("\x1b[0m\x1b[H\x1b[2J \x1b[1;37m{title}\x1b[0m\r\n");
        for l in lines.iter().skip(top).take(page) {
            out += &format!(" {l}\r\n");
        }
        let end = (top + page).min(lines.len());
        let (row, dim) = (self.rows, self.dim());
        out += &format!("\x1b[{row};2H{dim}{end} of {} lines    up/down, page up/down    Esc: back\x1b[0m", lines.len());
        self.put(&out);
    }

    /// Under what a program has written: wait until the user has read it.
    pub fn pause(&mut self) {
        let _raw = term::Raw::new(&self.tty);
        self.flush_input();
        self.put("\x1b[0m\r\n  \x1b[1;37mPress Enter to go back.\x1b[0m");
        let mut buf = [0u8; 64];
        loop {
            let n = (&self.tty).read(&mut buf).unwrap_or_else(|_| {
                sys::sleep_ms(200);
                0
            });
            if keys(&buf[..n]).iter().any(|k| matches!(k, Key::Enter | Key::Escape | Key::Char(b' ' | b'q'))) {
                return;
            }
        }
    }

    /// Ask for one line under the box; None is Esc. Without `echo` the
    /// characters do not show (a password).
    pub fn ask(&mut self, title: &str, intro: &str, prompt: &str, echo: bool) -> Option<String> {
        let _raw = term::Raw::new(&self.tty);
        self.flush_input();
        let mut line: Vec<u8> = Vec::new();
        self.put(&format!("\x1b[0m\x1b[H\x1b[2J\r\n  \x1b[1;37m{title}\x1b[0m\r\n\r\n"));
        for l in wrap(intro, self.cols as usize - 4) {
            self.put(&format!("  {l}\r\n"));
        }
        self.put(&format!("\r\n  {prompt} \x1b[?25h"));
        let mut buf = [0u8; 64];
        let answer = 'read: loop {
            let n = (&self.tty).read(&mut buf).unwrap_or_else(|_| {
                sys::sleep_ms(200);
                0
            });
            for k in keys(&buf[..n]) {
                match k {
                    Key::Enter => break 'read Some(String::from_utf8_lossy(&line).into_owned()),
                    Key::Escape => break 'read None,
                    Key::Backspace if line.is_empty() => {}
                    Key::Backspace => {
                        // One character, however many bytes it has.
                        while line.pop().is_some_and(|c| c & 0xc0 == 0x80) {}
                        if echo {
                            self.put("\x08 \x08");
                        }
                    }
                    Key::Char(0x15) => line.clear(), // Ctrl+U
                    Key::Char(c) if c >= 0x20 && line.len() < 512 => {
                        line.push(c);
                        if echo {
                            let _ = (&self.tty).write_all(&[c]);
                        }
                    }
                    _ => {}
                }
            }
        };
        self.put("\x1b[?25l\r\n");
        answer
    }
}

/// Width and column (from 1) of the box, with `taken` columns at the right
/// edge for the code: in the middle of the screen if that leaves the code
/// alone, else as far left as needed.
fn place(cols: i32, taken: i32) -> (usize, i32) {
    let room = cols - taken;
    let w = (room - 4).clamp(30.min(cols), 72);
    let middle = (cols - w) / 2;
    let x = middle.min(room - w - 2).max(0);
    (w as usize, x + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_of_a_console() {
        assert_eq!(keys(b"\x1b[A\x1b[B\r"), [Key::Up, Key::Down, Key::Enter]);
        assert_eq!(keys(b"\x1bOA\x1b[1~\x1b[6~\x1b[F"), [Key::Up, Key::Home, Key::PageDown, Key::End]);
        assert_eq!(keys(b"\x1b"), [Key::Escape]);
        assert_eq!(keys(b"\x1b[[A3"), [Key::Char(b'3')]); // F1 is nothing
        assert_eq!(keys(b"a\x7f"), [Key::Char(b'a'), Key::Backspace]);
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij k", 4), ["abcd", "efgh", "ij k"]);
        assert_eq!(wrap("a\n\nb", 9), ["a", "", "b"]);
        assert!(wrap("", 5).is_empty());
    }

    #[test]
    fn the_box_and_the_code_never_overlap() {
        for (cols, taken) in [(80, 0), (128, 48), (120, 34), (240, 34), (100, 30), (160, 60)] {
            let (w, x) = place(cols, taken);
            assert!(x >= 1 && x - 1 + w as i32 <= cols - taken, "{cols} {taken}: {w} at {x}");
        }
    }
}
