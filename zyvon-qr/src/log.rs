//! The errors and warnings of one boot: collected, merged, and written as
//! the text of the QR code or as plain text for a terminal.

use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

/// syslog priority 0–3 is an error, 4 a warning.
pub const WARNING: u8 = 4;
const ERROR: u8 = 3;

/// Different messages kept per boot. A failing disk writes thousands.
const MAX_LINES: usize = 400;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Seconds since the kernel started, of the first one.
    pub at: f64,
    pub prio: u8,
    /// "kernel", "systemd", "cups.service", …
    pub source: String,
    pub text: String,
    /// How often it came.
    pub count: u32,
}

impl Line {
    pub fn is_error(&self) -> bool {
        self.prio <= ERROR
    }

    /// The message with its source, where the source says something.
    fn labelled(&self) -> String {
        let first = first_line(&self.text);
        match self.source.as_str() {
            "" | "kernel" | "systemd" => first,
            s => format!("{}: {first}", s.strip_suffix(".service").unwrap_or(s)),
        }
    }
}

#[derive(Default, Clone)]
pub struct Log {
    pub lines: Vec<Line>,
    /// Messages beyond MAX_LINES.
    pub more: u32,
    by_key: HashMap<(bool, String), usize>,
    seen: HashSet<(u64, u64)>,
}

fn hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// What makes two messages "the same one again": the text without memory
/// addresses and long numbers (sector 81923, pid 4711). Short numbers stay,
/// so "usb 1-4" and "usb 2-1" are two devices.
fn key(source: &str, text: &str) -> String {
    let mut out = format!("{source}\t");
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"0x") {
            i += 2;
            while i < b.len() && b[i].is_ascii_hexdigit() {
                i += 1;
            }
            out.push('#');
        } else if b[i].is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i - s >= 4 { out.push('#') } else { out.push_str(&text[s..i]) }
        } else {
            // A whole character (the text is UTF-8).
            let n = text[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[i..i + n]);
            i += n;
        }
    }
    out
}

/// No escape sequences and control characters in what we show.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.trim_end().chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            // ESC [ … letter, or ESC and one character
            if it.next() == Some('[') {
                while let Some(&n) = it.peek() {
                    it.next();
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
        } else if c == '\t' {
            out.push(' ');
        } else if c == '\n' || !c.is_control() {
            out.push(c);
        }
    }
    without_stamp(&out).to_string()
}

/// NetworkManager writes "<warn>  [1798342297.0859] device …": the level and
/// the time are known already.
fn without_stamp(s: &str) -> &str {
    let rest = s.strip_prefix('<').and_then(|r| r.split_once('>')).map(|(_, r)| r.trim_start());
    match rest.and_then(|r| r.strip_prefix('[')).and_then(|r| r.split_once("] ")) {
        Some((stamp, text)) if stamp.bytes().all(|b| b.is_ascii_digit() || b == b'.') => text,
        _ => s,
    }
}

fn first_line(text: &str) -> String {
    let mut it = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = it.next().unwrap_or("").to_string();
    if it.next().is_some() { format!("{first} ...") } else { first }
}

/// Plain ASCII: every phone reads it the same way.
fn ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            ' '..='~' => out.push(c),
            '\n' => out.push('\n'),
            '\u{2010}'..='\u{2015}' => out.push('-'),
            '\u{2018}' | '\u{2019}' | '\u{2032}' => out.push('\''),
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{ab}' | '\u{bb}' => out.push('"'),
            '\u{2026}' => out.push_str("..."),
            '\u{2192}' => out.push_str("->"),
            '\u{2022}' | '\u{b7}' => out.push('*'),
            '\u{a0}' => out.push(' '),
            _ => out.push('?'),
        }
    }
    out
}

/// At most `max` characters of an ASCII text.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max { text.to_string() } else { format!("{}...", text[..max.saturating_sub(3)].trim_end()) }
}

pub fn plural(n: usize, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        _ => format!("{n} {one}s"),
    }
}

/// What stands above the messages.
#[derive(Clone, Default)]
pub struct Head {
    pub version: String,
    pub kernel: String,
    pub id: String,
    /// Unix time, 0 while the clock is not known yet.
    pub started: u64,
    /// Still starting: more may come.
    pub open: bool,
    /// Why this boot does not work, in plain words.
    pub problems: Vec<String>,
}

pub fn short_id(id: &str) -> &str {
    &id[..id.len().min(8)]
}

impl Log {
    /// Add a message. `at_us` is its time in microseconds; the same message
    /// read twice (kernel buffer and journal, or the journal again after it
    /// moved to the disk) counts once. Returns true when something new came.
    pub fn add(&mut self, at_us: u64, prio: u8, source: &str, text: &str) -> bool {
        let text = clean(text);
        if text.trim().is_empty() || prio > WARNING {
            return false;
        }
        if self.seen.len() < 50_000 && !self.seen.insert((at_us, hash(&text))) {
            return false;
        }
        let k = (prio <= ERROR, key(source, &text));
        if let Some(&i) = self.by_key.get(&k) {
            let l = &mut self.lines[i];
            l.count += 1;
            l.prio = l.prio.min(prio);
            l.at = l.at.min(at_us as f64 / 1e6);
            return true;
        }
        if self.lines.len() >= MAX_LINES {
            self.more += 1;
            return true;
        }
        self.by_key.insert(k, self.lines.len());
        self.lines.push(Line { at: at_us as f64 / 1e6, prio, source: source.to_string(), text, count: 1 });
        true
    }

    pub fn from_lines(lines: Vec<Line>, more: u32) -> Log {
        Log { lines, more, ..Log::default() }
    }

    pub fn errors(&self) -> usize {
        self.lines.iter().filter(|l| l.is_error()).count()
    }

    pub fn warnings(&self) -> usize {
        self.lines.len() - self.errors()
    }

    /// Errors or warnings: the gravest first, then by time.
    fn sorted(&self, errors: bool) -> Vec<&Line> {
        let mut v: Vec<&Line> = self.lines.iter().filter(|l| l.is_error() == errors).collect();
        // emergency, alert and critical (0-2) before plain errors
        v.sort_by(|a, b| (a.prio == ERROR).cmp(&(b.prio == ERROR)).then(a.at.total_cmp(&b.at)));
        v
    }

    pub fn counts(&self, open: bool) -> String {
        match (self.errors(), self.warnings()) {
            (0, 0) if open => "No errors or warnings so far.".into(),
            (0, 0) => "No errors or warnings.".into(),
            (e, w) => format!("{}, {}", plural(e, "error"), plural(w, "warning")),
        }
    }

    /// The text of the QR code: at most `max` bytes of plain ASCII, the
    /// gravest first, and at the end how to see what did not fit.
    pub fn qr_text(&self, head: &Head, max: usize) -> String {
        // (The initramfs does not know the version.)
        let mut top = format!("{}\n", format!("zyvon OS {}", head.version).trim_end());
        let mut second = Vec::new();
        if head.started > 0 {
            second.push(crate::sys::date(head.started));
        }
        if !head.id.is_empty() {
            second.push(format!("boot {}", short_id(&head.id)));
        }
        if !head.kernel.is_empty() {
            second.push(format!("Linux {}", head.kernel));
        }
        top += &second.join(", ");
        top.push('\n');
        for p in &head.problems {
            top += &format!("PROBLEM: {}\n", cut(&ascii(p), 160));
        }
        top += &self.counts(head.open);
        top.push('\n');
        let top = ascii(&top);

        let mut best = String::new();
        for width in [160, 110, 76] {
            let (text, all) = self.fill(&top, max, width);
            best = text;
            if all {
                break;
            }
        }
        best
    }

    /// `top` and as many messages as fit; true when all of them did.
    fn fill(&self, top: &str, max: usize, width: usize) -> (String, bool) {
        let total = self.lines.len() + self.more as usize;
        let tail = |n: usize| format!("+{n} more: zyvon-qr -t -y\n");
        let mut out = cut(top, max);
        let mut shown = 0;
        'all: for (errors, title) in [(true, "\nERRORS\n"), (false, "\nWARNINGS\n")] {
            for (i, l) in self.sorted(errors).into_iter().enumerate() {
                let mut line = if i == 0 { title.to_string() } else { String::new() };
                line += &format!("- {}", cut(&ascii(&l.labelled()), width));
                if l.count > 1 {
                    line += &format!(" (x{})", l.count);
                }
                line.push('\n');
                let rest = total - shown - 1;
                let need = if rest > 0 { tail(rest).len() } else { 0 };
                if out.len() + line.len() + need > max {
                    break 'all;
                }
                out += &line;
                shown += 1;
            }
        }
        if shown < total {
            let t = tail(total - shown);
            if out.len() + t.len() <= max {
                out += &t;
            }
        }
        out.truncate(out.trim_end().len());
        (out, shown == total)
    }

    /// Everything, for a terminal.
    pub fn full_text(&self) -> String {
        let mut out = String::new();
        for (errors, title) in [(true, "Errors"), (false, "Warnings")] {
            let lines = self.sorted(errors);
            if lines.is_empty() {
                continue;
            }
            out += &format!("\n{title}\n");
            for l in lines {
                let src = l.source.strip_suffix(".service").unwrap_or(&l.source);
                let many = if l.count > 1 { format!("  (x{})", l.count) } else { String::new() };
                let mut it = l.text.lines().filter(|t| !t.trim().is_empty());
                out += &format!("  {:>7.1}s  {:<16} {}{many}\n", l.at, src, it.next().unwrap_or(""));
                for t in it.take(20) {
                    out += &format!("  {:8}  {:<16} {t}\n", "", "");
                }
            }
        }
        if self.more > 0 {
            out += &format!("\n  and {} more of the same kind: zyvon-qr -t -Y writes the whole log\n", self.more);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head() -> Head {
        Head { version: "1.46.0 Fun".into(), kernel: "7.3.8".into(), id: "3f9c21d84f57".into(), ..Head::default() }
    }

    #[test]
    fn repeated_messages_are_one_line() {
        let mut l = Log::default();
        assert!(l.add(1_000_000, 3, "kernel", "I/O error, dev sda, sector 81923 op 0x0"));
        assert!(l.add(1_500_000, 3, "kernel", "I/O error, dev sda, sector 99999923 op 0x1"));
        // the very same one, read again from the journal
        assert!(!l.add(1_500_000, 3, "kernel", "I/O error, dev sda, sector 99999923 op 0x1"));
        l.add(2_000_000, 3, "kernel", "usb 1-4: device descriptor read/64, error -71");
        l.add(2_100_000, 3, "kernel", "usb 2-1: device descriptor read/64, error -71");
        assert_eq!(l.lines.len(), 3);
        assert_eq!(l.lines[0].count, 2);
        assert_eq!((l.errors(), l.warnings()), (3, 0));
    }

    #[test]
    fn info_and_empty_messages_do_not_count() {
        let mut l = Log::default();
        assert!(!l.add(1, 6, "x", "hello"));
        assert!(!l.add(1, 3, "x", " \n"));
        assert!(l.lines.is_empty());
    }

    #[test]
    fn the_text_never_exceeds_its_limit_and_is_ascii() {
        let mut l = Log::default();
        for i in 0..300u64 {
            l.add(i * 1000, if i % 3 == 0 { 3 } else { 4 }, "foo.service", &format!("dev{} — “größer” … →", i % 1000));
        }
        for max in [80, 134, 300, 858, 1273] {
            let t = l.qr_text(&head(), max);
            assert!(t.len() <= max, "{} > {max}", t.len());
            assert!(t.is_ascii());
            if max >= 134 {
                assert!(t.contains("more: zyvon-qr -t -y"), "{t}");
            }
        }
        assert!(l.qr_text(&head(), 1273).contains("dev0 - \"gr??er\" ... ->"));
    }

    #[test]
    fn gravest_first() {
        let mut l = Log::default();
        l.add(1, 4, "kernel", "a warning");
        l.add(2, 3, "kernel", "an error");
        l.add(3, 0, "kernel", "panic");
        let t = l.qr_text(&head(), 1273);
        let at = |s: &str| t.find(s).unwrap();
        assert!(at("panic") < at("an error") && at("an error") < at("a warning"), "{t}");
        assert!(t.contains("2 errors, 1 warning"));
        assert!(!t.contains("more:"));
    }

    #[test]
    fn a_clean_boot_says_so() {
        let l = Log::default();
        assert!(l.qr_text(&head(), 500).ends_with("No errors or warnings."));
        assert!(l.qr_text(&Head { open: true, ..head() }, 500).ends_with("so far."));
    }

    #[test]
    fn escape_sequences_go() {
        assert_eq!(clean("\x1b[1;31mFailed\x1b[0m to\tstart\x07"), "Failed to start");
        assert_eq!(clean("<warn>  [1798342297.0859] device (wlp1s0): link timed out."), "device (wlp1s0): link timed out.");
        assert_eq!(clean("<b> [x] y"), "<b> [x] y");
        assert_eq!(first_line("\n Traceback:\n  more\n"), "Traceback: ...");
    }

    #[test]
    fn a_flood_keeps_a_bounded_list() {
        let mut l = Log::default();
        for i in 0..2000u64 {
            l.add(i, 4, "kernel", &format!("message {}{}", (b'a' + (i % 26) as u8) as char, i % 977));
        }
        assert_eq!(l.lines.len(), MAX_LINES);
        assert!(l.more > 0);
    }
}
