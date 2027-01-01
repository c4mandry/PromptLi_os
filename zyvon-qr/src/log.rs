//! The errors and warnings of one boot: collected, merged, and written as
//! the text of the QR code or as plain text for a terminal.

use crate::notes;
use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

/// syslog priority 0–3 is an error, 4 a warning.
pub const WARNING: u8 = 4;
pub const ERROR: u8 = 3;

/// Different messages kept per boot (and as many notes). A failing disk
/// writes thousands.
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
    /// The errors and warnings.
    pub lines: Vec<Line>,
    /// What was logged as one and means no harm (see notes.rs).
    pub notes: Vec<Line>,
    /// Errors and warnings beyond MAX_LINES.
    pub more: u32,
    /// Where a message stands: in the notes?, an error?, its text.
    by_key: HashMap<(bool, bool, String), usize>,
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
    /// moved to the disk) counts once. Returns true when a new error or
    /// warning came.
    pub fn add(&mut self, at_us: u64, prio: u8, source: &str, text: &str) -> bool {
        let text = clean(text);
        if text.trim().is_empty() || prio > WARNING {
            return false;
        }
        if self.seen.len() < 50_000 && !self.seen.insert((at_us, hash(&text))) {
            return false;
        }
        let note = notes::is(source, prio, &text);
        let list = if note { &mut self.notes } else { &mut self.lines };
        let k = (note, prio <= ERROR, key(source, &text));
        if let Some(&i) = self.by_key.get(&k) {
            let l = &mut list[i];
            l.count += 1;
            l.prio = l.prio.min(prio);
            l.at = l.at.min(at_us as f64 / 1e6);
            return !note;
        }
        if list.len() >= MAX_LINES {
            self.more += !note as u32;
            return !note;
        }
        self.by_key.insert(k, list.len());
        list.push(Line { at: at_us as f64 / 1e6, prio, source: source.to_string(), text, count: 1 });
        !note
    }

    /// The messages of a record, notes and all. What is a note is decided
    /// here, so that older boots are shown with what is known today.
    pub fn from_lines(lines: Vec<Line>, more: u32) -> Log {
        let (notes, lines) = lines.into_iter().partition(|l| notes::is(&l.source, l.prio, &l.text));
        Log { lines, notes, more, ..Log::default() }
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

    fn notes_by_time(&self) -> Vec<&Line> {
        let mut v: Vec<&Line> = self.notes.iter().collect();
        v.sort_by(|a, b| a.at.total_cmp(&b.at));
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

        // Too much for the code: shorter lines, the warnings before the
        // errors (what went wrong often stands at the end of one).
        let mut best = String::new();
        for widths in [(240, 160), (240, 110), (240, 76), (160, 76), (110, 76), (76, 76)] {
            let (text, all) = self.fill(&top, max, widths);
            best = text;
            if all {
                break;
            }
        }
        best
    }

    /// `top` and as many messages as fit, the errors and the warnings cut at
    /// `widths`; true when all of them did.
    fn fill(&self, top: &str, max: usize, widths: (usize, usize)) -> (String, bool) {
        let total = self.lines.len() + self.more as usize;
        let tail = |n: usize| format!("+{n} more: zyvon-qr -t -y\n");
        let mut out = cut(top, max);
        let mut shown = 0;
        'all: for (errors, title) in [(true, "\nERRORS\n"), (false, "\nWARNINGS\n")] {
            for (i, l) in self.sorted(errors).into_iter().enumerate() {
                let mut line = if i == 0 { title.to_string() } else { String::new() };
                line += &format!("- {}", cut(&ascii(&l.labelled()), if errors { widths.0 } else { widths.1 }));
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
        let end = match self.notes.len() {
            _ if shown < total => tail(total - shown),
            0 => String::new(),
            n => format!("\n({}: zyvon-qr -t -y)\n", plural(n, "harmless note")),
        };
        if out.len() + end.len() <= max {
            out += &end;
        }
        out.truncate(out.trim_end().len());
        (out, shown == total)
    }

    /// Everything, for a terminal.
    pub fn full_text(&self) -> String {
        let mut out = String::new();
        for (title, lines) in [
            ("Errors", self.sorted(true)),
            ("Warnings", self.sorted(false)),
            ("Notes (nothing is wrong, though the PC logs them as errors or warnings)", self.notes_by_time()),
        ] {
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
        l.add(1, 4, "foo.service", "a warning");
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
            l.add(i, 3, "kernel", &format!("message {}{}", (b'a' + (i % 26) as u8) as char, i % 977));
        }
        assert_eq!(l.lines.len(), MAX_LINES);
        let more = l.more;
        assert!(more > 0);
        // A flood of notes takes no room from the errors and is not counted
        for i in 0..2000u64 {
            l.add(i, 4, "kernel", &format!("remark {}{}", (b'a' + (i % 26) as u8) as char, i % 977));
        }
        assert_eq!((l.lines.len(), l.notes.len(), l.more), (MAX_LINES, MAX_LINES, more));
    }

    #[test]
    fn notes_are_no_errors() {
        let mut l = Log::default();
        assert!(!l.add(1, 4, "kernel", "nvidia: loading out-of-tree module taints kernel."));
        assert!(!l.add(2, 3, "kernel", "ACPI Error: Aborting method \\_SB.X due to previous error (AE_NOT_FOUND)"));
        assert!(!l.add(3, 4, "kernel", "nvidia: loading out-of-tree module taints kernel."));
        assert_eq!((l.lines.len(), l.notes.len(), l.notes[0].count), (0, 2, 2));
        let t = l.qr_text(&head(), 858);
        assert!(t.contains("No errors or warnings.") && !t.contains("nvidia"), "{t}");
        assert!(t.ends_with("(2 harmless notes: zyvon-qr -t -y)"), "{t}");
        let t = l.full_text();
        assert!(t.contains("Notes (") && t.contains("nvidia: loading"), "{t}");
        // A record of an earlier boot is sorted the same way
        let mut all = l.lines.clone();
        all.extend(l.notes.clone());
        all.push(Line { at: 1.0, prio: 3, source: "kernel".into(), text: "I/O error, dev sda, sector 1".into(), count: 1 });
        let old = Log::from_lines(all, 0);
        assert_eq!((old.errors(), old.warnings(), old.notes.len()), (1, 0, 2));
    }

    #[test]
    fn an_error_is_cut_after_the_warnings() {
        let mut l = Log::default();
        let long = format!("[drm:nv_drm_atomic_commit [nvidia_drm]] *ERROR* {} Flip event timeout on head 0", "x".repeat(60));
        l.add(1, 3, "kernel", &long);
        for i in 0..6 {
            l.add(10 + i, 4, "foo.service", &format!("{} {}", (b'a' + i as u8) as char, "y".repeat(150)));
        }
        let t = l.qr_text(&head(), 858);
        assert!(t.contains("Flip event timeout on head 0"), "{t}");
        assert!(!t.contains("more:"), "{t}");
    }
}
