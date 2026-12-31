//! Reading ahead, for a system on a hard disk.
//!
//! A start reads some 2000 small pieces from all over the disk, and each of
//! them costs a hard disk a movement of its head: more processor cores do
//! not help against that. So this remembers what a start reads, and the next
//! one asks for all of it at once, in the order in which it lies on the
//! disk, while everything else is starting. What the desktop needs after the
//! login comes last, and only when nothing else wants the disk.
//!
//! It runs next to everything else, from the first moment of the initramfs
//! on. On an SSD it ends as soon as the system's file system is there.

use crate::sys;
use std::collections::HashSet;
use std::ffi::CString;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const LIST: &str = "/var/lib/zyvon/read-ahead";
const HEADER: &str = "zyvon-read-ahead 1";
/// Everything is counted in pages.
const PAGE: u64 = 4096;
/// Asked for with one call: more than this the kernel may leave out.
const CHUNK: u64 = 32;
/// Reading over a gap this small is faster than jumping over it.
const GAP: u64 = 16;
/// One sweep over the disk for everything would be the shortest way, but
/// systemd itself could come last. So what is needed first is read first, in
/// a few sweeps.
const SWEEPS: usize = 4;
/// How long after somebody signed in what is read still counts.
const SESSION: f64 = 40.0;
/// When nobody signs in, the part for the desktop stays as it was.
const NOBODY: f64 = 300.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    start: u64,
    len: u64,
}

/// A file the way the kernel names it to us: without a path, and without
/// reading the directories to it. A file that was replaced has another one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Handle {
    kind: i32,
    bytes: Vec<u8>,
}

/// A piece of a file.
type Piece = (Handle, Run);

#[derive(Default, Debug, PartialEq)]
struct List {
    /// The size of the first two parts when they were made without the help
    /// of an older list.
    clean: u64,
    /// Directories and the like: pieces of the partition itself.
    disk: Vec<Run>,
    /// Files, up to the login.
    start: Vec<Piece>,
    /// Files after it: the desktop.
    session: Vec<Piece>,
}

impl List {
    fn parse(text: &str) -> Option<List> {
        let mut lines = text.lines();
        let mut l = List { clean: lines.next()?.strip_prefix(HEADER)?.trim().parse().ok()?, ..List::default() };
        for line in lines {
            let mut f = line.split(' ');
            let (part, start, len) = (f.next()?, f.next()?.parse().ok()?, f.next()?.parse().ok()?);
            let run = Run { start, len };
            match part {
                "d" => l.disk.push(run),
                "s" => l.start.push((Handle::parse(f.next()?)?, run)),
                "u" => l.session.push((Handle::parse(f.next()?)?, run)),
                _ => return None,
            }
        }
        Some(l)
    }

    fn write(&self) -> String {
        let mut s = format!("{HEADER} {}\n", self.clean);
        for r in &self.disk {
            let _ = writeln!(s, "d {} {}", r.start, r.len);
        }
        for (name, part) in [("s", &self.start), ("u", &self.session)] {
            for (h, r) in part {
                let _ = writeln!(s, "{name} {} {} {}", r.start, r.len, h.write());
            }
        }
        s
    }

    fn size(&self) -> u64 {
        self.disk.iter().map(|r| r.len).sum::<u64>() + self.start.iter().map(|p| p.1.len).sum::<u64>()
    }

    /// What was read ahead is in memory, and so it is in the next list too,
    /// needed or not. When that has made the list half as long again, one
    /// start goes without it and makes a new one.
    fn grown(&self) -> bool {
        self.size() > self.clean + self.clean / 2
    }
}

impl Handle {
    /// "1:0a5b1c0044e2f310"
    fn write(&self) -> String {
        self.bytes.iter().fold(format!("{}:", self.kind), |s, b| s + &format!("{b:02x}"))
    }

    fn parse(s: &str) -> Option<Handle> {
        let (kind, hex) = s.split_once(':')?;
        let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        let bytes = (0..hex.len()).step_by(2).map(byte).collect::<Option<Vec<u8>>>()?;
        Some(Handle { kind: kind.parse().ok()?, bytes })
    }

    fn open(&self, root: &File) -> Option<File> {
        let mut raw = Vec::with_capacity(8 + self.bytes.len());
        raw.extend((self.bytes.len() as u32).to_ne_bytes());
        raw.extend(self.kind.to_ne_bytes());
        raw.extend(&self.bytes);
        let flags = libc::O_RDONLY | libc::O_NOATIME | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC;
        let fd = unsafe { libc::syscall(libc::SYS_open_by_handle_at, root.as_raw_fd(), raw.as_mut_ptr(), flags) };
        (fd >= 0).then(|| unsafe { File::from_raw_fd(fd as RawFd) })
    }
}

// ── Reading ───────────────────────────────────────────────────────

/// Ask for a piece; it comes while we go on.
fn ask(f: &File, r: Run) {
    let mut at = r.start;
    while at < r.start + r.len {
        let n = CHUNK.min(r.start + r.len - at);
        unsafe {
            libc::posix_fadvise(f.as_raw_fd(), (at * PAGE) as i64, (n * PAGE) as i64, libc::POSIX_FADV_WILLNEED);
        }
        at += n;
    }
}

/// Only when no other program wants the disk.
fn only_when_idle() {
    const WHO_PROCESS: libc::c_int = 1;
    const IDLE: libc::c_int = 3 << 13;
    unsafe { libc::syscall(libc::SYS_ioprio_set, WHO_PROCESS, 0, IDLE) };
}

/// `limit` pages before the login and again as many for the desktop: the
/// programs need memory too.
fn read(list: &List, root: &File, disk: &File, limit: u64) {
    // Without the directories no file can be opened.
    for r in &list.disk {
        ask(disk, *r);
    }
    let mut left = limit;
    for (file, r) in &list.start {
        let Some(n) = left.checked_sub(r.len) else { break };
        left = n;
        if let Some(f) = file.open(root) {
            ask(&f, *r);
        }
    }
    only_when_idle();
    let mut left = limit;
    let mut page = vec![0u8; (CHUNK * PAGE) as usize];
    for (file, r) in &list.session {
        use std::os::unix::fs::FileExt;
        let Some(n) = left.checked_sub(r.len) else { break };
        left = n;
        let Some(f) = file.open(root) else { continue };
        // One after the other: whoever else needs the disk is next.
        let mut at = r.start;
        while at < r.start + r.len {
            let n = CHUNK.min(r.start + r.len - at);
            if !matches!(f.read_at(&mut page[..(n * PAGE) as usize], at * PAGE), Ok(1..)) {
                break;
            }
            at += n;
        }
    }
}

// ── Which files are opened ────────────────────────────────────────

/// The files in the kernel's messages, with the process that opened them.
fn handles(buf: &[u8]) -> Vec<(i32, Handle)> {
    let u16_at = |i: usize| buf.get(i..i + 2).map(|b| u16::from_ne_bytes(b.try_into().unwrap()) as usize);
    let i32_at = |i: usize| buf.get(i..i + 4).map(|b| i32::from_ne_bytes(b.try_into().unwrap()));
    let mut out = Vec::new();
    let mut at = 0;
    // struct fanotify_event_metadata: length, version, length of this part
    // (at 6), what happened (at 8), file (at 16), process (at 20).
    while let (Some(len @ 24..), Some(head), Some(pid)) = (i32_at(at), u16_at(at + 6), i32_at(at + 20)) {
        let end = (at + len as usize).min(buf.len());
        // struct fanotify_event_info_fid: type 1, the file system (at 4),
        // then a struct file_handle: length, type, bytes.
        let i = at + head;
        if i < end
            && buf[i] == 1
            && let (Some(n), Some(kind)) = (i32_at(i + 12), i32_at(i + 16))
            && let Some(bytes) = buf.get(i + 20..i + 20 + n as usize)
        {
            out.push((pid, Handle { kind, bytes: bytes.to_vec() }));
        }
        at = end;
    }
    out
}

/// Every file of this file system that is opened from now on.
struct Watch {
    file: File,
    seen: HashSet<Handle>,
    start: Vec<Handle>,
    session: Vec<Handle>,
}

impl Watch {
    fn new() -> Option<Watch> {
        const REPORT_FID: libc::c_uint = 0x200;
        let flags = libc::FAN_CLOEXEC | libc::FAN_NONBLOCK | libc::FAN_UNLIMITED_QUEUE | REPORT_FID;
        let fd = unsafe { libc::fanotify_init(flags, libc::O_RDONLY as u32) };
        if fd < 0 {
            return None;
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let what = libc::FAN_MARK_ADD | libc::FAN_MARK_FILESYSTEM;
        let ok = unsafe { libc::fanotify_mark(fd, what, libc::FAN_OPEN, libc::AT_FDCWD, c"/".as_ptr()) } == 0;
        ok.then(|| Watch { file, seen: HashSet::new(), start: Vec::new(), session: Vec::new() })
    }

    fn collect(&mut self, session: bool) {
        use std::io::Read;
        let me = std::process::id() as i32;
        let mut buf = vec![0u8; 256 * 1024];
        while let Ok(n @ 1..) = self.file.read(&mut buf) {
            for (pid, h) in handles(&buf[..n]) {
                if pid != me && self.seen.insert(h.clone()) {
                    if session { self.session.push(h) } else { self.start.push(h) }
                }
            }
        }
    }
}

// ── What of them was read ─────────────────────────────────────────

/// How many of these pages are in memory.
fn cached(f: &File, r: Run) -> Option<u64> {
    const SYS_CACHESTAT: libc::c_long = 451;
    let range = [r.start * PAGE, r.len * PAGE];
    let mut stat = [0u64; 5];
    let e = unsafe { libc::syscall(SYS_CACHESTAT, f.as_raw_fd(), range.as_ptr(), stat.as_mut_ptr(), 0) };
    (e == 0).then_some(stat[0])
}

/// The parts of `r` that are in memory, in order, small gaps filled.
fn runs(count: &dyn Fn(Run) -> Option<u64>, r: Run, out: &mut Vec<Run>) {
    let n = count(r).unwrap_or(0);
    if n >= r.len {
        match out.last_mut() {
            Some(l) if r.start - (l.start + l.len) <= GAP => l.len = r.start + r.len - l.start,
            _ => out.push(r),
        }
    } else if n > 0 {
        let half = r.len.next_power_of_two() / 2;
        runs(count, Run { start: r.start, len: half }, out);
        runs(count, Run { start: r.start + half, len: r.len - half }, out);
    }
}

/// Where the piece starts on the disk (in pages), and how much of it lies
/// there in one go.
fn place(f: &File, r: Run) -> Option<(u64, u64)> {
    const FS_IOC_FIEMAP: libc::c_ulong = 0xC020_660B;
    // struct fiemap: start, length, flags|mapped, count|reserved, and one
    // struct fiemap_extent: logical, physical, length, 2 reserved, flags
    let mut m = [0u64; 4 + 7];
    m[0] = r.start * PAGE;
    m[1] = r.len * PAGE;
    m[3] = 1;
    if unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_FIEMAP as _, m.as_mut_ptr()) } != 0 || m[2] >> 32 == 0 {
        return None;
    }
    let (logical, physical, len) = (m[4] / PAGE, m[5] / PAGE, m[6] / PAGE);
    // UNKNOWN, DELALLOC and the like: not on the disk yet
    if physical == 0 || m[9] & 0x6 != 0 || logical > r.start {
        return None;
    }
    let skipped = r.start - logical;
    Some((physical + skipped, len.saturating_sub(skipped).clamp(1, r.len)))
}

/// The files with what was read of them: in a few parts, the way they were
/// opened, and each part in the order of the disk.
fn pieces(root: &File, device: u64, files: &[Handle]) -> Vec<Piece> {
    files.chunks(files.len().div_ceil(SWEEPS).max(1)).flat_map(|part| sweep(root, device, part)).collect()
}

fn sweep(root: &File, device: u64, files: &[Handle]) -> Vec<Piece> {
    let mut all: Vec<(u64, Piece)> = Vec::new();
    for h in files {
        let Some(f) = h.open(root) else { continue };
        let Ok(meta) = f.metadata() else { continue };
        if !meta.is_file() || meta.len() == 0 || meta.nlink() == 0 || meta.dev() != device {
            continue;
        }
        let mut read = Vec::new();
        runs(&|r| cached(&f, r), Run { start: 0, len: meta.len().div_ceil(PAGE) }, &mut read);
        for r in read {
            let mut rest = r;
            while rest.len > 0 {
                let Some((on_disk, n)) = place(&f, rest) else { break };
                all.push((on_disk, (h.clone(), Run { start: rest.start, len: n })));
                rest = Run { start: rest.start + n, len: rest.len - n };
            }
        }
    }
    all.sort_by_key(|p| p.0);
    all.into_iter().map(|p| p.1).collect()
}

// ── The program ───────────────────────────────────────────────────

/// Has somebody signed in? (Accounts start at 1000; the login managers have
/// smaller numbers.)
fn somebody_is_in() -> bool {
    fs::read_dir("/run/user").is_ok_and(|d| {
        d.flatten().any(|e| e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n >= 1000))
    })
}

/// A switch in /sys of a disk, also when `dev` is one of its partitions.
fn is_set(dev: &str, name: &str) -> Option<bool> {
    let read = |p: String| fs::read_to_string(p).ok().map(|s| s.trim() == "1");
    read(format!("{dev}/{name}")).or_else(|| read(format!("{dev}/../{name}")))
}

/// The hard disks and their partitions, held open. udev, fsck and systemd
/// all look at the same places of each partition, one after the other, to
/// see what is on it; the kernel forgets what they read when nobody has it
/// open, and the next one reads it from the disk again.
#[derive(Default)]
struct Held {
    seen: HashSet<String>,
    files: Vec<File>,
}

impl Held {
    fn look(&mut self) {
        let Ok(d) = fs::read_dir("/sys/class/block") else { return };
        for name in d.flatten().filter_map(|e| e.file_name().into_string().ok()) {
            if self.seen.contains(&name) {
                continue;
            }
            let dev = format!("/sys/class/block/{name}");
            let (Some(turns), Some(removable)) = (is_set(&dev, "queue/rotational"), is_set(&dev, "removable")) else {
                continue; // it is just being made
            };
            // Only real disks: one that encryption or LVM makes must be
            // free to go again.
            let real = ["device", "../device"].iter().any(|d| Path::new(&dev).join(d).exists());
            if turns && !removable && real {
                let Ok(f) = File::open(format!("/dev/{name}")) else { continue };
                look_for_file_systems(&f);
                self.files.push(f);
            }
            self.seen.insert(name);
        }
    }
}

/// The places where a partition says what is on it: asked for all at once,
/// before udev looks at them one by one.
fn look_for_file_systems(f: &File) {
    ask(f, Run { start: 0, len: 144 });
    for start in [256, 512, 768, 1024] {
        ask(f, Run { start, len: 1 });
    }
    let end = pages(f);
    for (before, len) in [(386, 1), (256, 1), (136, 136)] {
        if end > 2048 {
            ask(f, Run { start: end - before, len });
        }
    }
}

/// The size of a disk or partition.
fn pages(f: &File) -> u64 {
    unsafe { libc::lseek(f.as_raw_fd(), 0, libc::SEEK_END) }.max(0) as u64 / PAGE
}

/// The disk below the file system, when it is one with a moving head.
fn hard_disk(dev: u64) -> Option<File> {
    let sys = format!("/sys/dev/block/{}:{}", libc::major(dev), libc::minor(dev));
    if !is_set(&sys, "queue/rotational")? {
        return None;
    }
    let name = sys::conf_value(&fs::read_to_string(format!("{sys}/uevent")).ok()?, "DEVNAME")?;
    File::open(format!("/dev/{name}")).ok()
}

fn memory_pages() -> u64 {
    let mut i: libc::sysinfo = unsafe { std::mem::zeroed() };
    unsafe { libc::sysinfo(&mut i) };
    i.totalram * i.mem_unit as u64 / PAGE
}

/// Started in the initramfs. Once the system's file system is there, it
/// becomes our root, and stays that when the initramfs goes.
pub fn run(root: &str) -> i32 {
    if sys::boot_conf_off("READ_AHEAD") {
        return 0;
    }
    // The boot screen knows its own processes by their name.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"zyvon-ahead".as_ptr()) };
    let mut held = Held::default();
    let dev = |p: &str| fs::metadata(p).map(|m| m.dev()).ok();
    let device = loop {
        match dev(root) {
            Some(d) if Some(d) != dev("/") => break d,
            _ if sys::uptime() > 600.0 => return 1,
            _ => held.look(),
        }
        sys::sleep_ms(4);
    };
    let Some(disk) = hard_disk(device) else { return 0 };
    let Ok(path) = CString::new(root) else { return 1 };
    if unsafe { libc::chdir(path.as_ptr()) != 0 || libc::chroot(c".".as_ptr()) != 0 } {
        return 1;
    }
    let Ok(root) = File::open("/") else { return 1 };
    let watch = Watch::new();
    let old = fs::read_to_string(LIST).ok().and_then(|t| List::parse(&t)).unwrap_or_default();
    let clean = old.grown() || old.start.is_empty();
    std::thread::scope(|s| {
        if !clean {
            s.spawn(|| read(&old, &root, &disk, memory_pages() / 4));
        }
        if let Some(watch) = watch {
            record(watch, held, &root, &disk, device, &old, clean);
        }
    });
    0
}

fn record(mut watch: Watch, mut held: Held, root: &File, disk: &File, device: u64, old: &List, clean: bool) {
    let (mut login, mut signed_in) = (None, None);
    let mut meta = Vec::new();
    loop {
        sys::sleep_ms(200);
        let now = sys::uptime();
        watch.collect(login.is_some());
        if login.is_none() && crate::boot::handed_over() {
            login = Some(now);
            // What the partition's own pages hold by now, the start needed.
            runs(&|r| cached(disk, r), Run { start: 0, len: pages(disk) }, &mut meta);
        }
        if login.is_some_and(|t| now - t > 5.0) || now > 60.0 {
            held.files.clear(); // the disks are the user's again
        }
        if signed_in.is_none() && login.is_some() && somebody_is_in() {
            signed_in = Some(now);
        }
        if signed_in.is_some_and(|t| now - t > SESSION) || now > login.unwrap_or(now) + NOBODY || now > 900.0 {
            break;
        }
    }
    if login.is_none() {
        return;
    }
    let mut new = List { disk: meta, start: pieces(root, device, &watch.start), ..List::default() };
    new.clean = if clean { new.size() } else { old.clean };
    new.session = if signed_in.is_some() { pieces(root, device, &watch.session) } else { old.session.clone() };
    let _ = fs::create_dir_all("/var/lib/zyvon");
    let _ = sys::write_atomic(Path::new(LIST), &new.write(), 0o600);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_comes_back_as_it_was_written() {
        let piece = |n: u8, start, len| (Handle { kind: 1, bytes: vec![n, 0, 255, 16] }, Run { start, len });
        let l = List {
            clean: 100,
            disk: vec![Run { start: 7, len: 32 }],
            start: vec![piece(1, 0, 60), piece(1, 90, 58)],
            session: vec![piece(2, 1, 2)],
        };
        assert_eq!(List::parse(&l.write()), Some(l));
        assert_eq!(List::parse("zyvon-read-ahead 2 100\n"), None);
        assert_eq!(List::parse("zyvon-read-ahead 1 100\ns 1\n"), None);
        assert_eq!(List::parse("zyvon-read-ahead 1 100\ns 1 1 1:0a5\n"), None);
        assert_eq!(List::parse(""), None);
    }

    #[test]
    fn a_list_that_has_grown_by_half_is_made_again() {
        let mut l = List { clean: 100, disk: vec![Run { start: 0, len: 150 }], ..List::default() };
        assert!(!l.grown());
        l.start.push((Handle { kind: 1, bytes: vec![1] }, Run { start: 0, len: 1 }));
        assert!(l.grown());
    }

    #[test]
    fn cached_parts_are_found_and_small_gaps_filled() {
        let pages: Vec<u64> = (3..10).chain(20..30).chain(100..101).chain(1000..1024).collect();
        let count = |r: Run| Some(pages.iter().filter(|&&p| p >= r.start && p < r.start + r.len).count() as u64);
        let mut out = Vec::new();
        runs(&count, Run { start: 0, len: 1024 }, &mut out);
        let run = |start, len| Run { start, len };
        assert_eq!(out, [run(3, 27), run(100, 1), run(1000, 24)]);
        let mut all = Vec::new();
        runs(&|r| Some(r.len), run(0, 77), &mut all);
        assert_eq!(all, [run(0, 77)]);
        let mut none = Vec::new();
        runs(&|_| None, run(0, 77), &mut none);
        assert!(none.is_empty());
    }

    #[test]
    fn files_in_the_kernels_messages() {
        // two events: process 5 opened a file with an 8-byte handle, then an
        // event without one (the queue was full)
        let mut b = Vec::new();
        let event = |b: &mut Vec<u8>, info: &[u8]| {
            b.extend((24 + info.len() as u32).to_ne_bytes());
            b.extend([3, 0]);
            b.extend(24u16.to_ne_bytes());
            b.extend(0x20u64.to_ne_bytes());
            b.extend((-1i32).to_ne_bytes());
            b.extend(5i32.to_ne_bytes());
            b.extend(info);
        };
        let mut info = vec![1, 0];
        info.extend(28u16.to_ne_bytes());
        info.extend([9; 8]);
        info.extend(8u32.to_ne_bytes());
        info.extend(1i32.to_ne_bytes());
        info.extend([7; 8]);
        event(&mut b, &info);
        event(&mut b, &[]);
        event(&mut b, &info);
        let h = Handle { kind: 1, bytes: vec![7; 8] };
        assert!(handles(&b) == [(5, h.clone()), (5, h)]);
        assert!(handles(&b[..30]).is_empty());
        assert!(handles(&[]).is_empty());
    }

    #[test]
    fn a_file_that_was_just_written_is_in_memory_and_has_a_place() {
        let path = std::env::temp_dir().join(format!("zyvon-ahead-{}", std::process::id()));
        fs::write(&path, vec![1u8; 40_000]).unwrap();
        let f = File::open(&path).unwrap();
        f.sync_all().unwrap();
        let whole = Run { start: 0, len: 10 };
        // Not every file system of a build machine can answer these.
        if let Some(n) = cached(&f, whole) {
            assert_eq!(n, 10);
        }
        if let Some((at, n)) = place(&f, whole) {
            assert!(at > 0 && (1..=10).contains(&n));
        }
        ask(&f, whole);
        let _ = fs::remove_file(&path);
    }
}
