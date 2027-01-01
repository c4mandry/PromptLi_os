//! pkx — the one fast package installer for zyvon OS.
//!
//! One command for everything: Debian packages (apt), AUR packages
//! (built with makepkg into native .debs by the zyvon pacman wrapper, which is what
//! makes `yay`/`paru` work natively too), vendor .debs through deb-get, and —
//! as a last resort — the prebuilt Chaotic-AUR repo. Search covers Debian + AUR in parallel, then
//! falls back to Chaotic-AUR and the other Debian suites on
//! packages.debian.org. Everything else delegates to the backend that owns
//! it — pkx is the single fast entry point.
//!
//! Commands (all have short aliases):
//!   pkx search <query>     apt + AUR in parallel
//!   pkx install <pkg...>   apt first, then deb-get, then the AUR
//!   pkx remove <pkg...>    remove packages
//!   pkx update             apt update+upgrade, then refresh AUR packages
//!   pkx list [--aur]       installed packages (* = built from AUR)
//!   pkx info <pkg>         package details
//!
//! Only std — no async runtime, no config files, starts instantly.

mod arch;
mod bundle;
mod debfile;
mod debian;
mod elf;
mod libs;

use std::env;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{exit, Command, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const AUR_PKGS: &str = "/var/lib/zyvon/aur-pkgs";
/// Legacy location from pre-rename releases (still read, merged).

fn usage() {
    println!(
        "pkx {VERSION} — one fast package installer for zyvon OS\n\
\n\
Everything installs through one command, tried in this order:\n\
  1. apt       Debian packages (main + whatever suites are enabled)\n\
  2. deb-get   ready-made vendor .debs (Chrome, VS Code, Zoom, GitHub releases;\n\
               deb-get itself is installed on the fly when needed)\n\
  3. pacman    AUR packages + their AUR deps, built with makepkg (yay/paru work too)\n\
  4. yay       prebuilt Chaotic-AUR packages (converted to .deb on install)\n\
\n\
Usage: pkx <command> [args]\n\
\n\
Pacman-style flags (single dash, combinable):\n\
  -S, -i <pkg...>        install (steps 1→4 above)\n\
  -Sy, -iy <pkg...>      refresh the package lists, then install\n\
  -Syu, -iyu, -yu        full update: refresh lists, upgrade packages,\n\
                         upgrade outdated AUR packages (+ install <pkg...>)\n\
  -y                     refresh the package lists only\n\
  -u, -Su                upgrade installed packages (no list refresh)\n\
  -Ss, -s <query>        search: apt + AUR in parallel; when both miss:\n\
                         deb-get, then Chaotic-AUR, then other Debian suites\n\
  -Qs, -ls <query>       search installed packages\n\
  -Si <pkg>              package details (repos, then AUR)\n\
  -Qi, -li <pkg>         details of an installed package\n\
  -R, -r <pkg...>        remove packages\n\
  -Rns, -rns <pkg...>    remove + purge config + autoremove leftovers\n\
  -Q, -l                 list installed packages (* = AUR-built)\n\
  -Qm, -lm               list AUR-built packages only\n\
  -U <file>              install a local .deb (or .pkg.tar.zst via pacman)\n\
  -V, -v                 print the pkx version\n\
  -h, --help             this help\n\
  Any other pacman operation (-Sw, -Sc, -Rs, -Qo, -Ql, -Qe, -Qu, -Qua, -Sua,\n\
  -Syyu, -Qdt, -D, -T, ...) runs through zyvon's pacman unchanged.\n\
\n\
Every apt command works too, with all its options, as with apt:\n\
  install | reinstall | remove | purge | autoremove | autopurge | update\n\
  upgrade | full-upgrade | search | show | list | policy | download | source\n\
  build-dep | satisfy | changelog | depends | rdepends | madison | hold\n\
  unhold | showmanual | clean | autoclean | ...\n\
  Options can come before or after the command:\n\
    pkx install --no-install-recommends -t trixie-backports foo\n\
    pkx -y --no-install-recommends install foo\n\
    pkx install foo=1.2-1   pkx install foo/trixie-backports   pkx install ./x.deb\n\
  pacman options (--needed, --asdeps, --devel, --overwrite <glob>) go to\n\
  the AUR builder, apt options go to apt.\n\
\n\
Examples:\n\
  pkx install neofetch      Debian first; builds from the AUR when Debian\n\
                            doesn't have it\n\
  pkx search \"video editor\"   searches everything, in the order above\n\
  pkx -Syu                  full system update (same as apt upgrade +\n\
                            pacman -Syu, plus AUR upgrades)\n\
  pkx -Qs zsh               which installed packages mention zsh\n\
  pkx -Qi bash              everything dpkg knows about bash\n\
  pkx -Rns zoom             remove zoom, its config, and now-unused deps\n\
  pkx -U ./app.deb          install a downloaded .deb with deps resolved\n\
  pkx -Qm                   what came from outside Debian (AUR/Chaotic)\n\
  pkx update                refresh the package lists (like apt update)\n\
  pkx up                    full update (alias for -Syu)\n\
\n\
Any user can run pkx: sudo is used automatically where root is needed\n\
(install/remove/update/...); search/list/info run unprivileged.\n\
No config files, no state to sync — pkx starts instantly and delegates\n\
to the backend that owns each source."
    );
}

/// Print a command line exactly as it will be spawned (for --dry-run).
fn cmd_str(argv: &[&str]) -> String {
    argv.iter()
        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Spawn a child inheriting stdio, prefixing `sudo` when not root.
/// Returns the exit status, or -1 when the binary was not found.
fn run(argv: &[&str], need_root: bool) -> i32 {
    let argv: Vec<&str> = if need_root && unsafe { libc_geteuid() } != 0 {
        let mut v = vec!["sudo", "-E"];
        v.extend_from_slice(argv);
        v
    } else {
        argv.to_vec()
    };
    match Command::new(argv[0]).args(&argv[1..]).status() {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("pkx: failed to run {}: {e}", cmd_str(&argv));
            -1
        }
    }
}

unsafe extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
    #[link_name = "signal"]
    fn libc_signal(sig: i32, handler: usize) -> usize;
    #[link_name = "isatty"]
    fn libc_isatty(fd: i32) -> i32;
    #[link_name = "statvfs"]
    fn libc_statvfs(path: *const std::ffi::c_char, buf: *mut u64) -> i32;
}

/// Is someone at a terminal to answer questions (stdin is a tty)?
fn stdin_is_tty() -> bool {
    unsafe { libc_isatty(0) == 1 }
}

const SIGPIPE: i32 = 13;
const SIG_DFL: usize = 0;

fn is_root() -> bool {
    unsafe { libc_geteuid() == 0 }
}

/// Re-exec the whole command under sudo once, at entry, instead of letting
/// every backend spawn its own sudo (which prompts repeatedly and loses
/// environment/exit-code fidelity).
fn reexec_root() -> ! {
    let exe = env::current_exe().unwrap_or_else(|_| "pkx".into());
    let args: Vec<String> = env::args().skip(1).collect();
    let err = Command::new("sudo").arg("-E").arg(&exe).args(&args).exec();
    eprintln!("pkx: root is required and sudo failed: {err}");
    eprintln!("pkx: log in as root or add your user to the sudo group");
    exit(1);
}

fn root_for(op: &str) {
    let needs_root = matches!(
        op,
        "install" | "install-refresh" | "full-update" | "refresh" | "upgrade"
            | "remove" | "purge" | "clean" | "local-install"
    );
    if needs_root && !is_root() {
        reexec_root();
    }
}

/// Search every PATH entry without executing the binary.
fn find_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin.contains('/') {
        return false;
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

/// "==> [######..............] (2/6) brave-bin": `done` packages of `total`
/// finished, the bar filled by that share.
fn step_line(done: usize, total: usize, name: &str) -> String {
    const W: usize = 20;
    let fill = if total == 0 { W } else { done * W / total };
    format!(
        "==> [{}{}] ({}/{}) {}",
        "#".repeat(fill),
        ".".repeat(W - fill),
        done + 1,
        total,
        name
    )
}

/// apt-get with the flags that make non-interactive installs survivable:
/// wait for a busy dpkg lock, keep existing conffiles, no prompts.
fn apt(argv: &[&str]) -> i32 {
    let mut args: Vec<&str> = vec![
        "-o",
        "DPkg::Lock::Timeout=300",
        "-o",
        "Dpkg::Options::=--force-confdef",
        "-o",
        "Dpkg::Options::=--force-confold",
        // The progress bar `apt` shows; apt-get draws it only when asked
        // (and only on a terminal).
        "-o",
        "Dpkg::Progress-Fancy=1",
        "-y",
    ];
    args.extend_from_slice(argv);
    // stderr passes through pkx, which notes apt running out of disk space.
    let mut child = match Command::new("apt-get")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("APT_LISTCHANGES_FRONTEND", "none")
        .args(&args)
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pkx: failed to run apt-get: {e}");
            return -1;
        }
    };
    if let Some(mut err) = child.stderr.take() {
        let mut buf = [0u8; 4096];
        // The end of the previous read, so a message split across two
        // reads is still seen.
        let mut tail: Vec<u8> = Vec::new();
        loop {
            let n = match std::io::Read::read(&mut err, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut stderr = std::io::stderr();
            let _ = stderr.write_all(&buf[..n]);
            let _ = stderr.flush();
            tail.extend_from_slice(&buf[..n]);
            if no_space_message(&String::from_utf8_lossy(&tail)) {
                APT_NO_SPACE.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let keep = tail.len().saturating_sub(200);
            tail.drain(..keep);
        }
    }
    match child.wait() {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("pkx: apt-get: {e}");
            -1
        }
    }
}

/// apt-get without its chatter: what it says is shown only when it fails.
fn apt_quiet(argv: &[&str]) -> bool {
    let o = Command::new("apt-get")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("APT_LISTCHANGES_FRONTEND", "none")
        .args(["-qq", "-y", "-o", "DPkg::Lock::Timeout=300", "-o", "Dpkg::Use-Pty=0"])
        .args(["-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"])
        .args(argv)
        .stdin(Stdio::null())
        .output();
    match o {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stderr);
            if no_space_message(&text) {
                APT_NO_SPACE.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            eprint!("{text}");
            false
        }
        Err(e) => {
            eprintln!("pkx: failed to run apt-get: {e}");
            false
        }
    }
}

/// Set when apt said the disk is full: every later source would fail the
/// same way (the AUR step died at "mktemp: No space left on device" and pkx
/// then reported only "could not install").
static APT_NO_SPACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn no_space_message(text: &str) -> bool {
    text.contains("No space left on device") || text.contains("You don't have enough free space")
}

/// Below this much free space where installs write, pkx does not start:
/// apt cannot unpack, the AUR cannot build, and every step fails in turn.
const LOW_SPACE_MB: u64 = 200;
const SPACE_PATHS: [&str; 4] = ["/", "/var", "/var/cache/apt/archives", "/var/tmp"];

/// Free space in MB on the filesystem holding `path` — as root, including
/// the blocks reserved for root, as apt counts it.
fn free_mb(path: &str) -> Option<u64> {
    let c = std::ffi::CString::new(path).ok()?;
    // struct statvfs: f_bsize, f_frsize, f_blocks, f_bfree, f_bavail, …
    // (unsigned long / 64-bit counts), 112 bytes on 64-bit Linux.
    let mut buf = [0u64; 16];
    if unsafe { libc_statvfs(c.as_ptr(), buf.as_mut_ptr()) } != 0 {
        return None;
    }
    let unit = if buf[1] != 0 { buf[1] } else { buf[0] };
    let blocks = if unsafe { libc_geteuid() } == 0 { buf[3] } else { buf[4] };
    Some(blocks.saturating_mul(unit) / (1024 * 1024))
}

/// "the disk is full (/var: 12 MB free)" for the first of `paths` with
/// less than LOW_SPACE_MB free.
fn low_space(paths: &[&str], free: impl Fn(&str) -> Option<u64>) -> Option<String> {
    paths.iter().find_map(|p| {
        free(p)
            .filter(|mb| *mb < LOW_SPACE_MB)
            .map(|mb| format!("the disk is full ({p}: {mb} MB free)"))
    })
}

/// Stop when the disk is full — before starting, and after a step failed —
/// with the reason, instead of trying every other source in turn.
fn stop_if_disk_full() {
    let why = low_space(&SPACE_PATHS, free_mb).or_else(|| {
        APT_NO_SPACE
            .load(std::sync::atomic::Ordering::Relaxed)
            .then(|| "apt ran out of disk space".to_string())
    });
    if let Some(why) = why {
        eprintln!("pkx: {why}: free some space first (see `df -h`; `sudo pkx clean` removes cached downloads), then run this again");
        exit(1);
    }
}

fn apt_update() -> i32 {
    let rc = apt(&["update"]);
    if rc == 0 {
        let _ = std::fs::create_dir_all("/var/lib/zyvon");
        let _ = std::fs::write(LISTS_STAMP, b"");
    }
    rc
}

/// Touched after every successful apt update. The lists' own file times
/// are the servers' Last-Modified dates: old for a quiet repository, and
/// one repository dates its index in the year 2446, which made every
/// install refresh the lists first (pkx counted a future time as stale).
const LISTS_STAMP: &str = "/var/lib/zyvon/apt-lists-refreshed";

/// Are the package lists older than a week? pkx's own stamp decides; a
/// system without one goes by the newest index file, where a time in the
/// future counts as now.
fn lists_stale(
    now: std::time::SystemTime,
    stamp: Option<std::time::SystemTime>,
    newest: Option<std::time::SystemTime>,
) -> bool {
    stamp
        .or(newest)
        .map(|t| now.duration_since(t).unwrap_or_default().as_secs() > 7 * 24 * 60 * 60)
        .unwrap_or(true)
}

/// Install the tools a backend needs. Returns false when apt could not
/// provide one of them; the caller then reports a precise backend error.
fn ensure_tools(tools: &[(&str, &str)]) -> bool {
    let mut missing: Vec<&str> = Vec::new();
    for (bin, pkg) in tools {
        if !find_in_path(bin) {
            missing.push(pkg);
        }
    }
    missing.sort_unstable();
    missing.dedup();
    if missing.is_empty() {
        return true;
    }
    println!("[prep] installing {}", missing.join(" "));
    let mut args = vec!["install"];
    args.extend(missing.iter().copied());
    apt(&args) == 0
}

/// The repositories apt names in "Conflicting values set for option
/// Signed-By regarding source <URI> <suite>: <a> != <b>" errors (any
/// option), without a trailing "/". apt reads no source at all while one
/// such conflict exists, so every install fails.
fn apt_conflict_uris(stderr: &str) -> Vec<String> {
    let mut uris: Vec<String> = Vec::new();
    for line in stderr.lines() {
        if !line.contains("Conflicting values set for option") {
            continue;
        }
        let Some(src) = line.split(" regarding source ").nth(1) else {
            continue;
        };
        if let Some(uri) = src.split_whitespace().next() {
            let uri = uri.trim_end_matches('/').to_string();
            if !uris.contains(&uri) {
                uris.push(uri);
            }
        }
    }
    uris
}

/// The stanzas of a deb822 .sources file, as line-index ranges
/// (blank lines separate them).
fn deb822_stanzas(lines: &[&str]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if l.trim().is_empty() {
            if let Some(s) = start.take() {
                out.push(s..i);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(s..lines.len());
    }
    out
}

/// The value of a deb822 field in one stanza (case-insensitive name,
/// continuation lines included).
fn deb822_field(lines: &[&str], r: &std::ops::Range<usize>, name: &str) -> Option<String> {
    let mut val: Option<String> = None;
    for l in &lines[r.clone()] {
        if l.starts_with('#') {
            continue;
        }
        if l.starts_with(' ') || l.starts_with('\t') {
            if let Some(v) = val.as_mut() {
                v.push(' ');
                v.push_str(l.trim());
            }
            continue;
        }
        if val.is_some() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                val = Some(v.trim().to_string());
            }
        }
    }
    val
}

/// A one-line "deb [opts] URI suite comps" entry's URI and its signed-by.
fn list_entry(line: &str) -> Option<(String, Option<String>)> {
    let l = line.trim();
    let rest = l.strip_prefix("deb-src ").or_else(|| l.strip_prefix("deb "))?.trim_start();
    let (opts, rest) = match rest.strip_prefix('[') {
        Some(r) => r.split_once(']').map(|(o, r)| (o, r.trim_start()))?,
        None => ("", rest),
    };
    let uri = rest.split_whitespace().next()?.trim_end_matches('/').to_string();
    let signed = opts
        .split_whitespace()
        .find_map(|o| o.strip_prefix("signed-by="))
        .map(String::from);
    Some((uri, signed))
}

/// Does this sources file define `uri`? Returns its Signed-By (a path,
/// an inline key, or "" when it names none).
fn sources_entry(text: &str, uri: &str, deb822: bool) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if deb822 {
        for r in deb822_stanzas(&lines) {
            if deb822_field(&lines, &r, "Enabled").is_some_and(|v| v.eq_ignore_ascii_case("no")) {
                continue;
            }
            let uris = deb822_field(&lines, &r, "URIs").unwrap_or_default();
            if uris.split_whitespace().any(|u| u.trim_end_matches('/') == uri) {
                return Some(deb822_field(&lines, &r, "Signed-By").unwrap_or_default());
            }
        }
        None
    } else {
        lines
            .iter()
            .filter_map(|l| list_entry(l))
            .find(|(u, _)| u == uri)
            .map(|(_, s)| s.unwrap_or_default())
    }
}

/// The same file with every entry for `uri` switched off: "Enabled: no" in
/// a deb822 stanza, a comment for a one-line entry. `why` goes in a comment.
fn sources_disable(text: &str, uri: &str, deb822: bool, why: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    if deb822 {
        let hit: Vec<std::ops::Range<usize>> = deb822_stanzas(&lines)
            .into_iter()
            .filter(|r| {
                deb822_field(&lines, r, "URIs")
                    .unwrap_or_default()
                    .split_whitespace()
                    .any(|u| u.trim_end_matches('/') == uri)
            })
            .collect();
        out.push(format!("# {why}"));
        out.push(String::new());
        for (i, l) in lines.iter().enumerate() {
            if hit.iter().any(|r| r.start == i) {
                out.push("Enabled: no".to_string());
            }
            let enabled_line = l.split_once(':').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("Enabled"));
            if enabled_line && hit.iter().any(|r| r.contains(&i)) {
                continue;
            }
            out.push((*l).to_string());
        }
    } else {
        for l in &lines {
            match list_entry(l) {
                Some((u, _)) if u == uri => out.push(format!("# {why}: {}", l.trim())),
                _ => out.push((*l).to_string()),
            }
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// One file that defines a conflicting repository.
struct SourceDef {
    path: String,
    /// Under sources.list.d (pkx edits only those, never the base lists).
    extra: bool,
    /// Its Signed-By names a keyring that is not there.
    key_missing: bool,
    /// Written by deb-get (its name is in /etc/deb-get/aptrepos).
    debget: bool,
    modified: std::time::SystemTime,
}

/// Which definition stays: a base list over sources.list.d, one whose key
/// exists, the vendor's own file over the copy deb-get wrote (the vendor's
/// package rewrites its file on every update, deb-get does not), then the
/// newest.
fn sources_keeper(defs: &[SourceDef]) -> usize {
    let mut best = 0;
    for (i, d) in defs.iter().enumerate().skip(1) {
        let b = &defs[best];
        let rank = |x: &SourceDef| (!x.extra, !x.key_missing, !x.debget, x.modified);
        if rank(d) > rank(b) {
            best = i;
        }
    }
    best
}

/// apt stops reading every source when two files define one repository
/// with different keys. deb-get adds its own file for a vendor repository
/// and some vendor packages then add theirs (Warp: warp-terminal.sources
/// next to warpdotdev.sources); after that every apt install failed with
/// "The list of sources could not be read". Keep one definition, switch
/// the others off, and say so. Returns true when something was changed.
fn fix_apt_sources() -> bool {
    let mut changed = false;
    for _ in 0..8 {
        let Ok(out) = Command::new("apt-cache").arg("policy").output() else {
            return changed;
        };
        let uris = apt_conflict_uris(&String::from_utf8_lossy(&out.stderr));
        if uris.is_empty() {
            return changed;
        }
        let debget_repos: Vec<String> = std::fs::read_to_string("/etc/deb-get/aptrepos")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_whitespace().next().map(String::from))
            .collect();
        let mut files: Vec<(String, bool)> = vec![("/etc/apt/sources.list".into(), false)];
        if let Ok(rd) = std::fs::read_dir("/etc/apt/sources.list.d") {
            let mut names: Vec<String> = rd
                .filter_map(Result::ok)
                .map(|e| e.path().to_string_lossy().into_owned())
                .filter(|p| p.ends_with(".list") || p.ends_with(".sources"))
                .collect();
            names.sort();
            files.extend(names.into_iter().map(|p| (p, true)));
        }
        let mut progress = false;
        for uri in &uris {
            let mut defs: Vec<SourceDef> = Vec::new();
            for (path, extra) in &files {
                let Ok(text) = std::fs::read_to_string(path) else { continue };
                let Some(key) = sources_entry(&text, uri, path.ends_with(".sources")) else {
                    continue;
                };
                let stem = std::path::Path::new(path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                defs.push(SourceDef {
                    path: path.clone(),
                    extra: *extra,
                    key_missing: key.starts_with('/') && !std::path::Path::new(&key).exists(),
                    debget: *extra && debget_repos.contains(&stem),
                    modified: std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH),
                });
            }
            if defs.len() < 2 {
                continue;
            }
            let keep = sources_keeper(&defs);
            for (i, d) in defs.iter().enumerate() {
                if i == keep || !d.extra {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&d.path) else { continue };
                let why = format!(
                    "pkx switched this off: {} defines the same repository with another key, and apt reads no source while both are on",
                    defs[keep].path
                );
                let new = sources_disable(&text, uri, d.path.ends_with(".sources"), &why);
                if std::fs::write(&d.path, new).is_ok() {
                    println!(
                        "[prep] apt: {} and {} both define {uri} with different keys (apt then reads no source at all) — kept {}, switched off the copy in {}",
                        defs[keep].path, d.path, defs[keep].path, d.path
                    );
                    changed = true;
                    progress = true;
                }
            }
        }
        if !progress {
            eprintln!("pkx: apt cannot read its sources (conflicting definitions of {}) — see apt-cache policy", uris.join(", "));
            return changed;
        }
    }
    changed
}

/// Repair an interrupted dpkg run and make sure apt actually has lists.
/// Without this, a half-configured package makes every later install fail
/// and an empty /var/lib/apt/lists makes every package look like "not in
/// Debian", wrongly sending everything to the AUR.
fn preflight() {
    stop_if_disk_full();
    fix_apt_sources();
    let broken = Command::new("dpkg")
        .arg("--audit")
        .output()
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);
    if broken {
        println!("[prep] repairing an interrupted dpkg state…");
        let _ = run(&["dpkg", "--configure", "-a"], false);
        let _ = apt(&["install", "-f"]);
    }
    let now = std::time::SystemTime::now();
    let mut newest: Option<std::time::SystemTime> = None;
    let mut has_lists = false;
    if let Ok(rd) = std::fs::read_dir("/var/lib/apt/lists") {
        for entry in rd.filter_map(Result::ok) {
            if entry.file_name().to_string_lossy().contains("Packages") {
                has_lists = true;
                if let Ok(md) = entry.metadata() {
                    if let Ok(modified) = md.modified() {
                        newest = Some(match newest {
                            Some(prev) if prev > modified => prev,
                            _ => modified,
                        });
                    }
                }
            }
        }
    }
    let stamp = std::fs::metadata(LISTS_STAMP).and_then(|m| m.modified()).ok();
    // Stale lists make a package look absent from Debian, which used to
    // send installs down the AUR path for no reason. Refresh after a week.
    if !has_lists || lists_stale(now, stamp, newest) {
        println!("[prep] apt lists are missing or stale — refreshing…");
        let _ = apt_update();
    }
}

/// Run a command and capture stdout (UTF-8 lossy). (status, stdout)
fn capture(argv: &[&str]) -> (i32, String) {
    match Command::new(argv[0]).args(&argv[1..]).output() {
        Ok(out) => (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        Err(e) => {
            eprintln!("pkx: failed to run {}: {e}", cmd_str(argv));
            (-1, String::new())
        }
    }
}

/// Is the AUR backend available? Only the zyvon pacman wrapper counts —
/// a real Arch pacman on a Debian base would fail with empty repositories
/// (its -V banner names the zyvon OS wrapper; the wrapper also lives at
/// /usr/local/bin, ahead of the real /usr/bin/pacman on PATH).
fn aur_backend() -> Option<String> {
    let candidates = ["/usr/local/bin/pacman", "pacman"];
    for c in candidates {
        let Ok(out) = Command::new(c).arg("-V").output() else {
            continue;
        };
        let banner = String::from_utf8_lossy(&out.stdout);
        if banner.contains("zyvon OS wrapper") {
            return Some(c.to_string());
        }
    }
    None
}

/// Can apt install this name right now? A simulated install is exact:
/// `apt-cache show` also succeeds for a purely virtual package that has no
/// installation candidate (apt would then fail and waste a round trip).
fn pkg_in_apt(pkg: &str) -> bool {
    Command::new("apt-get")
        .args(["-s", "-qq", "install", pkg])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Does an installed package provide `pkg`? apt installs a name that only
/// exists as another package's Provides (fortune → fortune-mod); pkx then
/// found no package "fortune", called the install failed and went on to
/// a doomed AUR build.
fn pkg_provided(pkg: &str) -> bool {
    let (st, out) = capture(&["dpkg-query", "-W", "-f=${db:Status-Abbrev}${Provides}\n"]);
    st == 0
        && out
            .lines()
            .any(|l| l.starts_with("ii") && provides_name(l.get(3..).unwrap_or(""), pkg))
}

/// Is `name` in a Provides field ("fortune, foo (= 1.0)")?
fn provides_name(provides: &str, name: &str) -> bool {
    provides
        .split(',')
        .any(|p| p.split_whitespace().next() == Some(name))
}

fn pkg_installed(pkg: &str) -> bool {
    if pkg.is_empty() || pkg.contains('/') {
        return false;
    }
    if let Ok(out) = Command::new("dpkg-query")
        .args(["-W", "-f=${Status}", pkg])
        .output()
    {
        if String::from_utf8_lossy(&out.stdout).contains("install ok installed") {
            return true;
        }
    }
    // Helpers ship as <name>-bin (yay-bin provides yay); a runnable binary
    // means the user already has what they asked for.
    find_in_path(pkg)
}

fn aur_installed() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(t) = std::fs::read_to_string(AUR_PKGS) {
        for l in t.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if !out.iter().any(|e| e == l) {
                out.push(l.to_string());
            }
        }
    }
    out
}

/// AUR RPC search with retry/backoff (the AUR rate-limits per IP with 429).
/// Returns JSON text or "" on failure.
fn aur_rpc(url: &str) -> String {
    for (attempt, pause) in [(1, 3u64), (2, 8), (3, 15)] {
        // -f makes curl fail (exit 22) on HTTP 429/5xx instead of
        // returning the error body as "success".
        let (st, out) = capture(&["curl", "-sf", "--max-time", "20", url]);
        if st == 0 && !out.trim().is_empty() {
            return out;
        }
        eprintln!("pkx: AUR request failed (attempt {attempt}/3), retrying in {pause}s…");
        std::thread::sleep(std::time::Duration::from_secs(pause));
    }
    String::new()
}

/// Minimal JSON extraction: values of the named keys in the flat AUR
/// results array (no serde dependency — keeps the binary small and fast).
/// Scans for `"key": "value"` pairs; non-string values are skipped.
fn json_fields(json: &str, names: &[&str]) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new(); names.len()];
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            // Read the key up to the closing quote (skipping escapes).
            let mut ke = i + 1;
            while ke < bytes.len() {
                if bytes[ke] == b'\\' {
                    ke += 2;
                    continue;
                }
                if bytes[ke] == b'"' {
                    break;
                }
                ke += 1;
            }
            if ke >= bytes.len() {
                break;
            }
            let key = &json[i + 1..ke];
            // Skip whitespace, expect ':'.
            let mut k = ke + 1;
            while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\n' || bytes[k] == b'\t') {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b':' {
                // Skip whitespace, read the value: a quoted string or a
                // bare token (number / null / boolean).
                let mut v = k + 1;
                while v < bytes.len() && (bytes[v] == b' ' || bytes[v] == b'\n') {
                    v += 1;
                }
                if v >= bytes.len() {
                    break;
                }
                let mut val = String::new();
                if bytes[v] == b'"' {
                    let mut m = v + 1;
                    while m < bytes.len() && bytes[m] != b'"' {
                        if bytes[m] == b'\\' && m + 1 < bytes.len() {
                            // Escaped char: \" -> ", \\ -> \, \/ -> /
                            val.push(bytes[m + 1] as char);
                            m += 2;
                            continue;
                        }
                        val.push(bytes[m] as char);
                        m += 1;
                    }
                    if let Some(idx) = names.iter().position(|n| *n == key) {
                        out[idx].push(val.trim().to_string());
                    }
                    i = m + 1;
                    continue;
                }
                if bytes[v] == b'[' || bytes[v] == b'{' {
                    // Compound value (array/object): let the main loop keep
                    // scanning inside it for the next "key" instead of
                    // swallowing the whole structure as one token.
                    i = v;
                    continue;
                }
                let mut m = v;
                while m < bytes.len() && bytes[m] != b',' && bytes[m] != b'}' && bytes[m] != b']' {
                    val.push(bytes[m] as char);
                    m += 1;
                }
                if let Some(idx) = names.iter().position(|n| *n == key) {
                    out[idx].push(val.trim().to_string());
                }
                i = m;
                continue;
            }
            i = ke + 1;
            continue;
        }
        i += 1;
    }
    out
}

fn cmd_search(args: &[String]) {
    let is_flag = |a: &str| a.len() > 1 && a.starts_with('-');
    let apt_flags: Vec<String> = args.iter().filter(|a| is_flag(a)).cloned().collect();
    let terms: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !is_flag(a))
        .collect();
    if terms.is_empty() {
        eprintln!("pkx: search needs a query");
        exit(2);
    }
    let q = terms.join(" ");
    // apt and AUR in parallel — two threads, whichever finishes first prints first.
    let apt_argv: Vec<String> = vec!["apt-cache".to_string(), "search".to_string()]
        .into_iter()
        .chain(apt_flags.iter().cloned())
        .chain([q.clone()])
        .collect();
    let apt_handle = std::thread::spawn(move || {
        let argv: Vec<&str> = apt_argv.iter().map(String::as_str).collect();
        let (_, out) = capture(&argv);
        out
    });
    let q_aur = q.clone();
    let aur_handle = std::thread::spawn(move || {
        let url = format!(
            "https://aur.archlinux.org/rpc/v5/search/{}?by=name-desc",
            urlenc(&q_aur)
        );
        let json = aur_rpc(&url);
        if env::var_os("PKX_DEBUG_AUR").is_some() {
            eprintln!("pkx[dbg] url={url}");
            eprintln!("pkx[dbg] json={}", &json[..json.len().min(300)]);
        }
        if json.is_empty() {
            return String::new();
        }
        let f = json_fields(&json, &["Name", "Version", "Description"]);
        let mut out = String::new();
        for i in 0..f[0].len() {
            let ver = f[1].get(i).map(String::as_str).unwrap_or("");
            let desc = f[2].get(i).map(String::as_str).unwrap_or("");
            out.push_str(&format!("aur/{:<24} {:<12} {}\n", f[0][i], ver, desc));
        }
        out
    });

    // zyvon's own answer first: an extras script, or the successor of a
    // name Debian 13 does not have (ntop → ntopng).
    let mut hint = false;
    if terms.len() == 1 {
        let t = terms[0].to_ascii_lowercase();
        if let Some(script) = zyvon_extra(&t) {
            println!("[zyvon] {t}");
            println!("{:<24} {}", t, zyvon_extra_desc(&script));
            println!("{:<24} install: pkx -S {t}", "");
            hint = true;
        } else if let Some((new, why)) = successor(&t) {
            println!("[zyvon] {t} → {new}");
            println!("{why}.");
            println!("install: pkx -S {new}   (pkx -S {t} does the same)");
            hint = true;
        } else if let Some(why) = gone(&t) {
            println!("[zyvon] {t}");
            println!("{why}");
            hint = true;
        }
        if hint {
            println!();
        }
    }
    let apt_out = apt_handle.join().unwrap_or_default();
    if !apt_out.trim().is_empty() {
        println!("[apt] {}", q);
        let lines: Vec<String> = apt_out
            .lines()
            .map(|line| {
                // apt-cache output: "pkg - description"
                if let Some((name, desc)) = line.split_once(" - ") {
                    format!("{:<24} {}", name, desc)
                } else {
                    line.to_string()
                }
            })
            .collect();
        for line in rank_lines(lines, &q) {
            println!("{line}");
        }
        println!();
    }
    let aur_out = aur_handle.join().unwrap_or_default();
    if !aur_out.trim().is_empty() {
        println!("[AUR] {}", q);
        for line in rank_lines(aur_out.lines().map(str::to_string).collect(), &q) {
            println!("{line}");
        }
        println!();
    }
    if hint && apt_out.trim().is_empty() && aur_out.trim().is_empty() {
        return;
    }
    if apt_out.trim().is_empty() && aur_out.trim().is_empty() {
        // Step 3: deb-get (third-party Debian packages).
        let debget = debget_manifest()
            .map(|m| debget_search(&q, &m))
            .unwrap_or_default();
        if !debget.is_empty() {
            println!("[deb-get] {q} — third-party Debian packages");
            for name in &debget {
                println!("{name}");
            }
            println!();
        }
        // Step 4: yay-style prebuilt repos (Chaotic-AUR).
        let chaotic = chaotic_index()
            .map(|html| chaotic_search(&q, &html))
            .unwrap_or_default();
        if !chaotic.is_empty() {
            println!("[chaotic-aur] {q} — prebuilt, installs via pkx");
            for stem in &chaotic {
                println!("{stem}");
            }
            println!();
        }
        // Informational last layer: other Debian suites on
        // packages.debian.org (not installable as-is here).
        let debian = if debget.is_empty() && chaotic.is_empty() {
            debian_extra_search(&q)
        } else {
            Vec::new()
        };
        if !debian.is_empty() {
            println!("[debian-other-suites] {q} — not in this repo's suite");
            for (suite, name) in &debian {
                println!("{suite:<24} {name}");
            }
            println!();
        }
        if debget.is_empty() && chaotic.is_empty() && debian.is_empty() {
            eprintln!(
                "pkx: nothing found for '{q}' (apt, AUR, deb-get, Chaotic-AUR, other Debian suites)"
            );
            exit(1);
        }
    }
}

/// Directory of zyvon "extras": install scripts for zyvon software that no
/// Debian or AUR repository carries (`<name>.sh`).
const ZYVON_EXTRAS: &str = "/usr/share/zyvon/extras";

/// Exit status of an extras script that failed and is the only good source
/// (nvidia-driver: Debian's own package would leave the PC without a
/// graphics driver).
const EXTRA_IS_FINAL: i32 = 4;

/// The extras install script for `pkg`, if zyvon ships one. Only plain
/// package names qualify (no paths, no `.deb` files, no version pins).
fn zyvon_extra(pkg: &str) -> Option<String> {
    zyvon_extra_in(ZYVON_EXTRAS, pkg)
}

fn zyvon_extra_in(dir: &str, pkg: &str) -> Option<String> {
    let plain = !pkg.is_empty()
        && pkg
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
        && !pkg.starts_with('.')
        && !pkg.ends_with(".deb");
    if !plain {
        return None;
    }
    let path = format!("{dir}/{pkg}.sh");
    std::path::Path::new(&path).is_file().then_some(path)
}

/// Names Debian 13 has no package for, and what to install instead:
/// discontinued programs (their successor), other distributions' names,
/// and command names. Used only when apt cannot install the typed name and
/// zyvon has no extras script for it.
const SUCCESSORS: &[(&str, &str, &str)] = &[
    (
        "ntop",
        "ntopng",
        "ntop was replaced by ntopng in 2013 (its last version, 5.0.1, needs Python 2, which Debian 13 no longer has)",
    ),
    ("youtube-dl", "yt-dlp", "youtube-dl is no longer maintained; yt-dlp is its maintained fork"),
    ("exa", "eza", "exa is no longer maintained; eza is its maintained fork"),
    ("netcat", "netcat-openbsd", "Debian has two netcats; netcat-openbsd is the usual one"),
    ("docker", "docker.io", "Debian's Docker engine is the docker.io package"),
    ("chromium-browser", "chromium", "Debian's Chromium package is called chromium"),
    ("ifconfig", "net-tools", "ifconfig comes with net-tools"),
    ("netstat", "net-tools", "netstat comes with net-tools"),
    ("python", "python3", "Debian's Python is python3"),
    ("python-pip", "python3-pip", "pip for Debian's Python is python3-pip"),
    ("pip", "python3-pip", "pip for Debian's Python is python3-pip"),
    ("pip3", "python3-pip", "pip for Debian's Python is python3-pip"),
    ("java", "default-jdk", "Debian's Java (OpenJDK) is default-jdk"),
    ("openjdk", "default-jdk", "Debian's Java (OpenJDK) is default-jdk"),
    ("node", "nodejs", "Debian's Node.js is nodejs"),
    ("yarn", "yarnpkg", "Debian's Yarn is yarnpkg (the command is yarnpkg)"),
    ("rust", "cargo", "Debian's Rust is rustc + cargo; cargo brings both"),
    ("nvim", "neovim", "nvim is the neovim package"),
    ("tldr", "tealdeer", "Debian's tldr client is tealdeer (the command is tldr)"),
    // Vendor apps: their own .deb and apt repository, through deb-get.
    ("vscode", "code", "Visual Studio Code is the code package, from Microsoft's repository"),
    ("visual-studio-code", "code", "Visual Studio Code is the code package, from Microsoft's repository"),
    ("google-chrome", "google-chrome-stable", "Google Chrome is google-chrome-stable, from Google's repository"),
    ("chrome", "google-chrome-stable", "Google Chrome is google-chrome-stable, from Google's repository"),
    ("spotify", "spotify-client", "Spotify's Linux app is spotify-client, from Spotify's repository"),
    ("brave", "brave-browser", "Brave is brave-browser, from Brave's repository"),
    ("teams", "teams-for-linux", "Microsoft ended Teams for Linux; teams-for-linux is the maintained client"),
    ("vscodium", "codium", "VSCodium is the codium package, from the VSCodium repository"),
    ("vivaldi", "vivaldi-stable", "Vivaldi is vivaldi-stable, from Vivaldi's repository"),
    ("microsoft-edge", "microsoft-edge-stable", "Microsoft Edge is microsoft-edge-stable, from Microsoft's repository"),
    ("opera", "opera-stable", "Opera is opera-stable, from Opera's repository"),
    ("onlyoffice", "onlyoffice-desktopeditors", "ONLYOFFICE's desktop app is onlyoffice-desktopeditors, from ONLYOFFICE's repository"),
    ("dbeaver", "dbeaver-ce", "DBeaver's free edition is dbeaver-ce"),
    ("slack", "slack-desktop", "Slack's Linux app is slack-desktop"),
    ("zerotier", "zerotier-one", "ZeroTier is the zerotier-one package, from ZeroTier's repository"),
    ("protonvpn", "proton-vpn-gnome-desktop", "Proton VPN's Linux app is proton-vpn-gnome-desktop, from Proton's repository"),
    ("tabby", "tabby-terminal", "The Tabby terminal is tabby-terminal"),
    ("plex", "plexmediaserver", "Plex Media Server is plexmediaserver, from Plex's repository"),
    ("nextcloud", "nextcloud-desktop", "Debian packages the Nextcloud desktop client (nextcloud-desktop), not the server"),
    // Debian names for what people type (other distributions' names,
    // command names, short names).
    ("obs", "obs-studio", "OBS is the obs-studio package"),
    ("lua", "lua5.4", "Debian's current Lua is lua5.4"),
    ("r", "r-base", "Debian's R is r-base"),
    ("ninja", "ninja-build", "Debian's Ninja is ninja-build"),
    ("android-tools", "android-sdk-platform-tools", "adb and fastboot come with android-sdk-platform-tools"),
    ("mariadb", "mariadb-server", "The MariaDB database is mariadb-server"),
    ("borg", "borgbackup", "Borg is the borgbackup package"),
    ("dust", "du-dust", "Debian's dust is the du-dust package"),
    ("doublecmd", "doublecmd-qt", "Double Commander is doublecmd-qt (or doublecmd-gtk)"),
    ("kde", "kde-standard", "The KDE Plasma desktop with its standard apps is kde-standard"),
    ("budgie", "budgie-desktop", "The Budgie desktop is budgie-desktop"),
    ("poetry", "python3-poetry", "Debian's Poetry is python3-poetry"),
    ("openshot", "openshot-qt", "Debian's OpenShot is openshot-qt"),
    ("nvidia", "nvidia-driver", "NVIDIA's graphics driver is nvidia-driver"),
    ("nvidia-open", "nvidia-driver", "NVIDIA's graphics driver is nvidia-driver (with the open kernel modules where they fit the card)"),
    ("nvidia-dkms", "nvidia-driver", "NVIDIA's graphics driver is nvidia-driver"),
    ("nvidia-open-dkms", "nvidia-driver", "NVIDIA's graphics driver is nvidia-driver (with the open kernel modules where they fit the card)"),
    ("steam", "steam-installer", "Debian's Steam is steam-installer (from contrib; it adds 32-bit libraries)"),
    ("mgba", "mgba-qt", "Debian's mGBA is mgba-qt (or mgba-sdl)"),
    // Not in Debian 13: the AUR package under its AUR name.
    ("telegram", "telegram-desktop-bin", "Debian 13 has no Telegram; telegram-desktop-bin is the official build"),
    ("whatsapp", "zapzap", "WhatsApp has no Linux app; ZapZap is a WhatsApp Web desktop app"),
    ("pycharm-community", "pycharm", "PyCharm Community became part of the one PyCharm in 2025"),
    ("intellij-idea-community", "intellij-idea-ultimate-edition", "IntelliJ IDEA Community became part of the one IntelliJ IDEA in 2025"),
    ("eclipse", "eclipse-java-bin", "The Eclipse IDE for Java is eclipse-java-bin"),
    ("logseq", "logseq-desktop-bin", "Logseq's desktop app is logseq-desktop-bin"),
    ("notion-app", "notion-app-electron", "Notion has no Linux app; notion-app-electron wraps the web app"),
];

/// Names that cannot work on Debian 13 at all, with the reason.
const GONE: [(&str, &str); 2] = [
    (
        "python2",
        "Python 2 reached its end of life in 2020: Debian 13 has no python2 and it does not build there. Use python3.",
    ),
    (
        "skype",
        "Microsoft shut Skype down in May 2025; Microsoft Teams replaced it (pkx -i teams).",
    ),
];

/// The AUR names of vendor apps that pkx installs under their Debian /
/// deb-get name. Used only when the vendor's own .deb could not be
/// installed (repository down, …): the AUR has no google-chrome-stable.
const AUR_NAMES: &[(&str, &str)] = &[
    ("google-chrome-stable", "google-chrome"),
    ("code", "visual-studio-code-bin"),
    ("spotify-client", "spotify"),
    ("brave-browser", "brave-bin"),
    ("microsoft-edge-stable", "microsoft-edge-stable-bin"),
    ("codium", "vscodium-bin"),
    ("opera-stable", "opera"),
    ("onlyoffice-desktopeditors", "onlyoffice-bin"),
    ("tabby-terminal", "tabby-bin"),
];

fn aur_name(pkg: &str) -> &str {
    AUR_NAMES.iter().find(|(deb, _)| *deb == pkg).map(|(_, aur)| *aur).unwrap_or(pkg)
}

fn successor(pkg: &str) -> Option<(&'static str, &'static str)> {
    SUCCESSORS.iter().find(|(old, _, _)| *old == pkg).map(|(_, new, why)| (*new, *why))
}

fn gone(pkg: &str) -> Option<&'static str> {
    GONE.iter().find(|(name, _)| *name == pkg).map(|(_, why)| *why)
}

/// The one-line description of an extras script (its second line, a
/// `# name — description` comment).
fn zyvon_extra_desc(path: &str) -> String {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.lines().nth(1).map(str::to_string))
        .and_then(|l| l.strip_prefix("# ").map(str::to_string))
        .unwrap_or_default()
}

/// Search rank of a package name for a query: exact name first, then
/// names that start with it, then names that contain it, then the rest
/// (matches in the description only).
fn search_rank(name: &str, q: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    let n = n.rsplit('/').next().unwrap_or(&n);
    let q = q.to_ascii_lowercase();
    if n == q {
        0
    } else if n.starts_with(&q) {
        1
    } else if n.contains(&q) {
        2
    } else {
        3
    }
}

/// Sort search result lines (name first on each line) by `search_rank`,
/// keeping the backend's own order within a rank.
fn rank_lines(lines: Vec<String>, q: &str) -> Vec<String> {
    let mut v: Vec<(u8, usize, String)> = lines
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let name = l.split_whitespace().next().unwrap_or("").to_string();
            (search_rank(&name, q), i, l)
        })
        .collect();
    v.sort_by_key(|(r, i, _)| (*r, *i));
    v.into_iter().map(|(_, _, l)| l).collect()
}

fn cmd_install(args: &[String]) {
    cmd_install_flags(args, false);
}

/// apt options whose value is the NEXT argument (`-t trixie-backports`).
const APT_VALUE_OPTS: [&str; 9] = [
    "-t",
    "--target-release",
    "--default-release",
    "-o",
    "--option",
    "-c",
    "--config-file",
    "-a",
    "--host-architecture",
];

/// Options only pacman / the AUR builder understands; apt would reject them.
const PACMAN_ONLY_OPTS: [&str; 11] = [
    "--noconfirm",
    "--confirm",
    "--needed",
    "--asdeps",
    "--asexplicit",
    "--devel",
    "--nodeps",
    "--noprogressbar",
    "--skippgpcheck",
    "--overwrite",
    "--aur",
];

/// Long command words; options typed before one of these (apt style,
/// `pkx -y --no-install-recommends install foo`) are moved after it.
const LONG_VERBS: [&str; 40] = [
    "install", "reinstall", "remove", "purge", "autoremove", "autopurge", "update",
    "upgrade", "full-upgrade", "dist-upgrade", "search", "show", "info", "list",
    "policy", "download", "source", "build-dep", "clean", "autoclean", "satisfy",
    "check", "changelog", "hold", "unhold", "showpkg", "depends", "rdepends",
    "madison", "add", "del", "rm", "up", "refresh", "installed", "find", "in",
    "i", "showmanual", "showauto",
];

/// An argument list split into apt options, pacman options and names.
#[derive(Debug, Default, PartialEq)]
struct Parsed {
    apt: Vec<String>,
    pacman: Vec<String>,
    names: Vec<String>,
}

impl Parsed {
    fn apt_has(&self, opts: &[&str]) -> bool {
        self.apt.iter().any(|a| opts.contains(&a.as_str()))
    }
}

fn parse_opts(args: &[String]) -> Parsed {
    let mut p = Parsed::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            p.names.extend(args[i + 1..].iter().cloned());
            break;
        }
        if !(a.len() > 1 && a.starts_with('-')) {
            p.names.push(args[i].clone());
            i += 1;
            continue;
        }
        let key = a.split('=').next().unwrap_or(a);
        if PACMAN_ONLY_OPTS.contains(&key) {
            p.pacman.push(args[i].clone());
            if key == "--overwrite" && !a.contains('=') && i + 1 < args.len() {
                p.pacman.push(args[i + 1].clone());
                i += 1;
            }
        } else {
            p.apt.push(args[i].clone());
            if APT_VALUE_OPTS.contains(&a) && i + 1 < args.len() {
                p.apt.push(args[i + 1].clone());
                i += 1;
            }
        }
        i += 1;
    }
    p
}

/// `-S…`, `-Q…`, `-R…`, `-U`, `-D…`, `-T`, `-F…`: a pacman operation.
fn is_pacman_op(tok: &str) -> bool {
    let b = tok.as_bytes();
    b.len() >= 2
        && b[0] == b'-'
        && b"SQRUDTF".contains(&b[1])
        && b[2..].iter().all(u8::is_ascii_alphabetic)
}

/// `-Syyu`, `-Suy`, `-Syy`, … → the canonical `-Syu` / `-Sy` / `-Su`.
fn canon_sync(tok: &str) -> &str {
    let Some(rest) = tok.strip_prefix("-S") else { return tok };
    if rest.is_empty() || !rest.bytes().all(|c| c == b'y' || c == b'u') {
        return tok;
    }
    match (rest.contains('y'), rest.contains('u')) {
        (true, true) => "-Syu",
        (true, false) => "-Sy",
        _ => "-Su",
    }
}

/// Move apt-style leading options behind the command word.
fn normalize_args(args: Vec<String>) -> Vec<String> {
    let Some(first) = args.first().map(String::as_str) else { return args };
    if !first.starts_with('-') || is_pacman_op(first) {
        return args;
    }
    if classify(first) != "unknown" && first != "-y" {
        return args;
    }
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !(a.len() > 1 && a.starts_with('-')) {
            if LONG_VERBS.contains(&a) {
                let mut out = vec![args[i].clone()];
                out.extend(args[..i].iter().cloned());
                out.extend(args[i + 1..].iter().cloned());
                return out;
            }
            return args;
        }
        if APT_VALUE_OPTS.contains(&a) {
            i += 1;
        }
        i += 1;
    }
    args
}

/// Hand a pacman operation to zyvon's pacman as typed (it elevates itself).
fn pacman_passthrough(args: &[String]) -> ! {
    let Some(bin) = aur_backend() else {
        eprintln!("pkx: zyvon's pacman is not installed (it comes back with: sudo pkx -Syu)");
        exit(1);
    };
    let err = Command::new(&bin).args(args).exec();
    eprintln!("pkx: could not run {bin}: {err}");
    exit(1);
}

/// A name apt must handle itself: `foo=1.2`, `foo/trixie-backports`, a path.
fn apt_only_name(name: &str) -> bool {
    name.contains('=') || name.contains('/') || name.ends_with(".deb")
}

/// Install, optionally refreshing the package lists first (`pkx -Sy pkg`).
/// apt options go to apt (all of them, values included), pacman-only
/// options go to the AUR builder; everything else is a package name.
fn cmd_install_flags(args: &[String], refresh: bool) {
    let p = parse_opts(args);
    let apt_flags: Vec<&str> = p.apt.iter().map(String::as_str).collect();
    let flags: Vec<&str> = p.pacman.iter().map(String::as_str).collect();
    if p.names.is_empty() {
        if refresh {
            cmd_refresh(&[]);
            return;
        }
        eprintln!("pkx: install needs at least one package name");
        exit(2);
    }
    // --reinstall / --only-upgrade / --download-only / pinned versions are
    // apt's job alone: never "already installed", never the AUR.
    let apt_direct_opts = p.apt_has(&[
        "--reinstall",
        "--only-upgrade",
        "--download-only",
        "-d",
        "--simulate",
        "--dry-run",
        "-s",
        "--fix-broken",
        "-f",
    ]);
    let pkgs: Vec<&String> = p.names.iter().collect();
    preflight();
    if refresh && apt_update() != 0 {
        eprintln!("pkx: apt update failed — continuing with the existing lists");
    }
    let mut failed = false;
    let total = pkgs.len();
    for (i, pkg) in pkgs.into_iter().enumerate() {
        // Several packages: say which one of how many is being worked on.
        if total > 1 {
            println!("\n{}", step_line(i, total, pkg));
        }
        if apt_direct_opts || apt_only_name(pkg) {
            let arg = if pkg.ends_with(".deb") && !pkg.contains('/') {
                format!("./{pkg}")
            } else {
                pkg.clone()
            };
            let mut argv: Vec<&str> = vec!["install"];
            argv.extend(&apt_flags);
            argv.push(&arg);
            let rc = if !apt_direct_opts && arg.ends_with(".deb") && std::path::Path::new(&arg).is_file() {
                debfile::install(std::path::Path::new(&arg), &apt_flags)
            } else {
                apt(&argv)
            };
            if rc != 0 {
                stop_if_disk_full();
                eprintln!("pkx: apt could not install {pkg}");
                failed = true;
            }
            continue;
        }
        if pkg_installed(pkg) {
            println!("[ok] {pkg} is already installed");
            continue;
        }
        // A name Debian 13 does not have: its successor / Debian name, or
        // a clear "this cannot work" instead of a long doomed build.
        let typed = pkg;
        let renamed;
        let mut pkg = pkg;
        if zyvon_extra(pkg).is_none() && !pkg_in_apt(pkg) {
            if let Some(why) = gone(pkg) {
                eprintln!("pkx: {pkg}: {why}");
                failed = true;
                continue;
            }
            if let Some((new, why)) = successor(pkg) {
                println!("[pkx] {why}.");
                println!("[pkx] installing {new} instead of {typed}");
                renamed = new.to_string();
                pkg = &renamed;
                if pkg_installed(pkg) {
                    println!("[ok] {pkg} is already installed");
                    continue;
                }
            }
        }
        let mut ok = false;

        // 0. zyvon extras: software that is in no Debian or AUR repository
        //    (duxdm, …) installs with its own script, which also adds its
        //    apt repository so later updates arrive with `pkx update`.
        if let Some(script) = zyvon_extra(pkg) {
            println!("[zyvon] installing {pkg} with {script}…");
            let rc = run(&["sh", &script], true);
            if rc == 0 && pkg_installed(pkg) {
                ok = true;
            } else if rc == EXTRA_IS_FINAL {
                eprintln!("pkx: could not install '{typed}'");
                failed = true;
                continue;
            } else {
                eprintln!("pkx: the zyvon install script for {pkg} failed — trying other sources");
            }
        }

        if let Some(arch) = foreign_arch_for(pkg) {
            if !ok && !ensure_foreign_arch(arch) {
                eprintln!("pkx: could not add the {arch} architecture that {pkg} needs");
            } else if !ok && find_in_path("zyvon-driver") {
                // Its games draw with this PC's graphics driver in 32 bits.
                run(&["zyvon-driver", "32bit"], true);
            }
        }

        // 1. apt (Debian repositories).
        if !ok && pkg_in_apt(pkg) {
            println!("[apt] installing {pkg}…");
            let mut argv: Vec<&str> = vec!["install"];
            argv.extend(&apt_flags);
            argv.push(pkg);
            if apt(&argv) == 0 && (pkg_installed(pkg) || pkg_provided(pkg)) {
                ok = true;
            } else {
                stop_if_disk_full();
                eprintln!("pkx: apt could not install {pkg} — trying other sources");
            }
        }

        // 2. deb-get: the vendor's own ready-made .deb (Chrome, VS Code,
        //    Zoom, Spotify, GitHub releases). Before the AUR: no compiling,
        //    and vendor repositories keep it updated through apt.
        if !ok {
            let manifest = debget_manifest();
            let in_debget = manifest
                .as_deref()
                .map(|m| debget_exists(pkg, m))
                .unwrap_or(false);
            if in_debget {
                if ensure_tools(&[("curl", "curl"), ("jq", "jq")])
                    && debget_install(pkg)
                    && pkg_installed(pkg)
                {
                    ok = true;
                } else {
                    stop_if_disk_full();
                    eprintln!("pkx: deb-get failed for {pkg} — trying the AUR");
                }
            }
        }

        // 3. The pacman wrapper: Arch names mapped to Debian (python-foo →
        //    python3-foo, gtk3 → libgtk-3-0t64, …), else the AUR — built with
        //    makepkg together with its whole AUR dependency tree, then
        //    <name>-bin (the upstream binaries repackaged) if the source
        //    build fails. The wrapper installs the build tools it needs, and
        //    only when the AUR has the package. pkx keeps the Chaotic-AUR
        //    step for itself (after the AUR), so the wrapper is told to skip
        //    it. A vendor app renamed for deb-get (chrome →
        //    google-chrome-stable) has another name in the AUR.
        let apkg = aur_name(pkg);
        if !ok {
            if let Some(pacman_bin) = aur_backend() {
                let mut argv: Vec<&str> = vec![&pacman_bin, "-S", "--noconfirm"];
                argv.extend(&flags);
                argv.push(apkg);
                // SAFETY: single-threaded at this point; only this
                // process's environment is changed, for the child.
                unsafe { env::set_var("PACMAN_NO_CHAOTIC", "1") };
                // pkx runs zyvon-session setup itself after the install.
                unsafe { env::set_var("ZYVON_NO_SESSION_SETUP", "1") };
                println!("[AUR] installing {apkg}…");
                let rc = run(&argv, true);
                unsafe { env::remove_var("PACMAN_NO_CHAOTIC") };
                unsafe { env::remove_var("ZYVON_NO_SESSION_SETUP") };
                if rc == 0 {
                    ok = true;
                } else {
                    stop_if_disk_full();
                    if aur_exists(apkg) == Some(true) {
                        eprintln!("pkx: AUR build failed for {apkg}");
                    }
                }
            } else {
                eprintln!("pkx: no AUR backend (zyvon pacman wrapper) is installed");
            }
        }

        // 4. Chaotic-AUR (prebuilt Arch packages, converted to .deb).
        if !ok {
            let hit = chaotic_index()
                .as_deref()
                .and_then(|html| chaotic_file(apkg, html));
            if let Some(file) = hit {
                println!("[chaotic-aur] installing prebuilt {apkg}…");
                if ensure_tools(&[
                    ("curl", "curl"),
                    ("bsdtar", "libarchive-tools"),
                    ("zstd", "zstd"),
                ]) && chaotic_install(apkg, &file)
                    && pkg_installed(apkg)
                {
                    ok = true;
                } else {
                    eprintln!("pkx: Chaotic-AUR install failed for {apkg}");
                }
            }
        }

        if !ok {
            stop_if_disk_full();
            eprintln!("pkx: could not install '{pkg}' (apt, deb-get, AUR, Chaotic-AUR)");
            failed = true;
        } else {
            session_setup(pkg);
        }
    }
    if failed {
        exit(1);
    }
}

/// A window manager or desktop from the AUR/apt only brings itself: on a
/// console-only system there is no X server, no terminal and none of the
/// helpers its default config calls, so it starts to an empty screen.
/// zyvon-session adds those when the package ships a session file (and
/// does nothing for every other package).
fn session_setup(pkg: &str) {
    const ZS: &str = "/usr/local/bin/zyvon-session";
    if std::path::Path::new(ZS).exists() {
        let _ = run(&[ZS, "setup", pkg], true);
    }
}

fn cmd_remove(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: remove needs at least one package name");
        exit(2);
    }
    let p = parse_opts(args);
    let mut argv: Vec<&str> = vec!["remove"];
    argv.extend(p.apt.iter().map(String::as_str));
    argv.extend(p.names.iter().map(String::as_str));
    exit(apt(&argv));
}

/// `pkx -y` — refresh the package lists only.
fn cmd_refresh(_args: &[String]) {
    preflight();
    if apt_update() != 0 {
        eprintln!("pkx: apt update failed");
        exit(1);
    }
    println!("[ok] package lists refreshed");
}

/// `pkx -u` — upgrade installed packages (no list refresh).
fn cmd_upgrade(args: &[String]) {
    preflight();
    let p = parse_opts(args);
    let mut argv: Vec<&str> = vec!["upgrade"];
    argv.extend(p.apt.iter().map(String::as_str));
    argv.extend(p.names.iter().map(String::as_str));
    if apt(&argv) != 0 {
        stop_if_disk_full();
        eprintln!("pkx: apt upgrade failed");
        exit(1);
    }
    let _ = apt(&["install", "-f"]);
    rebuild_aur(true);
}

/// apt-get upgrade with --with-new-pkgs: a Debian kernel security update
/// is a new package (linux-image-<new ABI>), which plain "upgrade" keeps
/// back for ever. (It still never removes a package.)
const UPDATE_UPGRADE: [&str; 2] = ["upgrade", "--with-new-pkgs"];

/// The environment for `zyvon-update --apply` after pkx's own apt update
/// and upgrade: when both succeeded, zyvon-update skips its second apt pass
/// (versions that do not know ZYVON_APT_DONE ignore it).
fn release_layer_env(apt_ok: bool) -> Option<(&'static str, &'static str)> {
    apt_ok.then_some(("ZYVON_APT_DONE", "1"))
}

/// `pkx -Syu [pkg...]` — refresh lists, upgrade everything, apply the OS
/// release layer, refresh AUR builds, then install any extra packages.
fn cmd_update(args: &[String]) {
    preflight();
    let mut rc = 0;
    if apt_update() != 0 {
        stop_if_disk_full();
        eprintln!("pkx: apt update failed: the package lists were not refreshed");
        rc = 1;
    }
    let p = parse_opts(args);
    let mut argv: Vec<&str> = UPDATE_UPGRADE.to_vec();
    argv.extend(p.apt.iter().map(String::as_str));
    if apt(&argv) != 0 {
        stop_if_disk_full();
        eprintln!("pkx: apt upgrade failed");
        rc = 1;
    }
    let _ = apt(&["install", "-f"]);
    debian::update_older();
    if find_in_path("zyvon-update") {
        println!("[zyvon] applying the OS release layer…");
        let mut cmd = Command::new("zyvon-update");
        cmd.arg("--apply");
        if let Some((k, v)) = release_layer_env(rc == 0) {
            cmd.env(k, v);
        }
        if !cmd.status().map(|st| st.success()).unwrap_or(false) {
            eprintln!("pkx: OS release layer failed (packages are still updated)");
            rc = 1;
        }
    }
    if !p.names.is_empty() {
        cmd_install(args);
    }
    rebuild_aur(rc == 0);
    nvidia_restart_note();
    if rc != 0 {
        eprintln!("pkx: the update did not finish: see the errors above");
        exit(rc);
    }
}

/// NVIDIA's libraries only work with the kernel module of the same
/// version, and after an update the old module is still loaded: programs
/// with 3D fail to start until the PC is restarted. Say so.
fn nvidia_restart_note() {
    let loaded = std::fs::read_to_string("/sys/module/nvidia/version").unwrap_or_default();
    if loaded.is_empty() {
        return;
    }
    let (_, installed) = capture(&["modinfo", "-F", "version", "nvidia"]);
    if nvidia_changed(&loaded, &installed) {
        println!(
            "[!] NVIDIA's driver was updated ({} → {}): restart the computer now; games and other 3D programs do not start before that.",
            loaded.trim(),
            installed.trim()
        );
    }
}

fn nvidia_changed(loaded: &str, installed: &str) -> bool {
    let (l, i) = (loaded.trim(), installed.trim());
    !l.is_empty() && !i.is_empty() && l != i
}

/// Upgrade the AUR packages that have a newer version in the AUR (the
/// wrapper compares installed vs AUR versions; -git packages need --devel).
/// `apt_ok`: apt's part went without errors; only then does it end with
/// "up to date" / "update complete".
fn rebuild_aur(apt_ok: bool) {
    let pkgs = aur_installed();
    if pkgs.is_empty() {
        if apt_ok {
            println!("[ok] system is up to date (no AUR packages installed)");
        }
        return;
    }
    let Some(pacman_bin) = aur_backend() else {
        eprintln!(
            "pkx: {} AUR package(s) recorded but no AUR backend is installed",
            pkgs.len()
        );
        return;
    };
    println!("[AUR] checking {} package(s) for updates…", pkgs.len());
    let mut argv: Vec<&str> = vec![&pacman_bin, "-Sua", "--noconfirm"];
    if env::args().any(|a| a == "--devel") {
        argv.push("--devel");
    }
    if run(&argv, true) != 0 {
        eprintln!("pkx: some AUR packages could not be upgraded (the installed versions are kept)");
    } else if apt_ok {
        println!("[ok] update complete");
    }
}

fn cmd_clean(_args: &[String]) {
    println!("Removing cached archives and unneeded packages…");
    // The archives first: on a full disk dpkg cannot remove anything before
    // there is some room, and this needs none.
    if apt(&["clean"]) != 0 {
        eprintln!("pkx: apt clean failed");
        exit(1);
    }
    if apt(&["autoremove"]) != 0 {
        eprintln!("pkx: autoremove failed");
        exit(1);
    }
    println!("[ok] cleaned");
}

fn cmd_list(args: &[String]) {
    let only_aur = args.iter().any(|a| a == "--aur" || a == "-a");
    let aur = aur_installed();
    let (st, out) = capture(&[
        "dpkg-query",
        "-W",
        "-f=${db:Status-Abbrev}\t${Package}\t${Version}\n",
    ]);
    if st != 0 {
        eprintln!("pkx: dpkg-query failed");
        exit(1);
    }
    for line in out.lines() {
        let mut parts = line.split('\t');
        let status = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        let ver = parts.next().unwrap_or("");
        let is_aur = aur.iter().any(|a| a == name);
        if only_aur && !is_aur {
            continue;
        }
        if !status.contains("ii") {
            continue;
        }
        println!("{:<28} {:<16} {}", name, ver, if is_aur { "*" } else { "" });
    }
    if only_aur && !aur.is_empty() {
        println!("\n* = installed from the AUR ({} total)", aur.len());
    }
}

fn cmd_info(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: info needs a package name");
        exit(2);
    }
    let pkg = &args[0];
    let (st, out) = capture(&["apt-cache", "show", pkg]);
    if st == 0 && !out.is_empty() {
        print!("{out}");
        return;
    }
    // Not in Debian — ask the AUR.
    let json = aur_rpc(&format!(
        "https://aur.archlinux.org/rpc/v5/info/{}",
        urlenc(pkg)
    ));
    if json.is_empty() {
        eprintln!("pkx: no info for '{pkg}' in Debian or the AUR");
        exit(1);
    }
    let f = json_fields(&json, &["Name", "Version", "Description", "URL", "NumVotes", "Maintainer"]);
    if f[0].is_empty() {
        eprintln!("pkx: no info for '{pkg}' in Debian or the AUR");
        exit(1);
    }
    println!("Repository: aur");
    for i in 0..f[0].len() {
        let g = |k: usize| f[k].get(i).map(String::as_str).unwrap_or("");
        println!("Name        : {}", g(0));
        println!("Version     : {}", g(1));
        println!("Description : {}", g(2));
        println!("URL         : {}", g(3));
        println!("Votes       : {}", g(4));
        println!("Maintainer  : {}", g(5));
        println!();
    }
}

/// `pkx -Qs <query>` — search installed packages (substring match).
fn cmd_search_installed(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: search needs a query");
        exit(2);
    }
    let q = args.join(" ").to_lowercase();
    let (st, out) = capture(&[
        "dpkg-query",
        "-W",
        "-f=${db:Status-Abbrev}\t${Package}\t${Version}\n",
    ]);
    if st != 0 {
        eprintln!("pkx: dpkg-query failed");
        exit(1);
    }
    let mut found = false;
    for line in out.lines() {
        if !line.contains("ii") || !line.to_lowercase().contains(&q) {
            continue;
        }
        let mut parts = line.split('\t');
        let _status = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        let ver = parts.next().unwrap_or("");
        println!("{:<28} {}", name, ver);
        found = true;
    }
    if !found {
        eprintln!("pkx: no installed package matches '{q}'");
        exit(1);
    }
}

/// `pkx -Qi <pkg>` — details of an installed package.
fn cmd_info_installed(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: info needs a package name");
        exit(2);
    }
    let pkg = &args[0];
    if run(&["dpkg", "-s", pkg], false) != 0 {
        eprintln!("pkx: '{pkg}' is not installed");
        exit(1);
    }
}

/// `pkx -Rns <pkg...>` — remove + purge config + autoremove leftovers.
fn cmd_remove_purge(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: remove needs at least one package name");
        exit(2);
    }
    let p = parse_opts(args);
    let mut argv: Vec<&str> = vec!["purge"];
    argv.extend(p.apt.iter().map(String::as_str));
    argv.extend(p.names.iter().map(String::as_str));
    let rc = apt(&argv);
    let _ = apt(&["autoremove"]);
    if rc != 0 {
        eprintln!("pkx: remove failed");
        exit(1);
    }
}

/// `pkx -U <file>` — install a local package file.
fn cmd_local_install(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: -U needs a package file");
        exit(2);
    }
    let file = &args[0];
    if !std::path::Path::new(file).exists() {
        eprintln!("pkx: no such file: {file}");
        exit(2);
    }
    let lower = file.to_lowercase();
    let is_arch = lower.ends_with(".pkg.tar.zst")
        || lower.ends_with(".pkg.tar.xz")
        || lower.ends_with(".pkg.tar");
    let st = if is_arch {
        match aur_backend() {
            Some(pacman_bin) => run(&[&pacman_bin, "-U", "--noconfirm", file], true),
            None => {
                eprintln!("pkx: no pacman backend installed for Arch packages");
                1
            }
        }
    } else {
        debfile::install(std::path::Path::new(file), &[])
    };
    exit(st);
}

/// `pkx -Qm` — list AUR-built packages only.
fn cmd_list_aur(_args: &[String]) {
    let only = ["--aur".to_string()];
    cmd_list(&only);
}

/// Percent-encode a query for a URL path segment.
fn urlenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The Chaotic-AUR prebuilt package index (~2 MB directory listing),
/// cached under /tmp for 10 minutes. Only fetched as a LAST RESORT when
/// the main sources (Debian + AUR) miss.
fn chaotic_index() -> Option<String> {
    let cache = "/tmp/pkx-chaotic-index.html";
    if let Ok(md) = std::fs::metadata(cache)
        && let Ok(modified) = md.modified()
        && let Ok(age) = std::time::SystemTime::now().duration_since(modified)
        && age.as_secs() < 600
        && let Ok(text) = std::fs::read_to_string(cache)
        && !text.is_empty()
    {
        return Some(text);
    }
    let (st, out) = capture(&[
        "curl",
        "-sfL",
        "--max-time",
        "40",
        "https://cdn-mirror.chaotic.cx/chaotic-aur/x86_64/",
    ]);
    if st == 0 && !out.trim().is_empty() {
        let _ = std::fs::write(cache, &out);
        return Some(out);
    }
    eprintln!("pkx: could not reach the Chaotic-AUR index");
    None
}

/// Substring search over the Chaotic-AUR index: package stems containing
/// `q` (e.g. "neofetch-git-7.1.0-1-x86_64"). The index is ONE minified
/// HTML line — scan for href occurrences, not lines.
fn chaotic_search(q: &str, html: &str) -> Vec<String> {
    let ql = q.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut from = 0;
    while let Some(rel) = html[from..].find("href=\"") {
        let i = from + rel;
        let rest = &html[i + 6..];
        let Some(j) = rest.find('"') else {
            break;
        };
        let fname = &rest[..j];
        from = i + 6 + j + 1;
        let Some(stem) = fname
            .strip_suffix(".pkg.tar.zst")
            .or_else(|| fname.strip_suffix(".pkg.tar.xz"))
        else {
            continue;
        };
        if stem.to_lowercase().contains(&ql) && !out.contains(&stem.to_string()) {
            out.push(stem.to_string());
        }
        if out.len() >= 20 {
            break;
        }
    }
    out
}

/// The exact package FILE for `pkg` in the Chaotic-AUR index
/// (`<pkg>-<ver>-x86_64.pkg.tar.zst`), if present.
fn chaotic_file(pkg: &str, html: &str) -> Option<String> {
    let needle = format!("\"{pkg}-");
    let mut from = 0;
    while let Some(rel) = html[from..].find(&needle) {
        let i = from + rel;
        let rest = &html[i + 1..];
        let Some(j) = rest.find('"') else {
            break;
        };
        let fname = &rest[..j];
        // Require a version digit right after "<pkg>-", so requesting
        // "yay" can never match "yay-bin-…" or "yay-git-…".
        let tail = fname
            .strip_prefix(&format!("{pkg}-"))
            .unwrap_or("");
        let versioned = tail
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false);
        if versioned && (fname.ends_with(".pkg.tar.zst") || fname.ends_with(".pkg.tar.xz")) {
            return Some(fname.to_string());
        }
        from = i + 1 + j + 1;
    }
    None
}

/// packages.debian.org across ALL suites — the Debian "extra places"
/// fallback. Returns (suite, package) pairs for the query.
fn debian_extra_search(q: &str) -> Vec<(String, String)> {
    let url = format!(
        "https://packages.debian.org/search?keywords={}&searchon=names&suite=all&section=all&arch=amd64",
        urlenc(q)
    );
    let (st, out) = capture(&["curl", "-sfL", "--max-time", "25", &url]);
    if st != 0 || out.is_empty() {
        return Vec::new();
    }
    let mut res: Vec<(String, String)> = Vec::new();
    for line in out.lines() {
        for part in line.split("href=\"/") {
            let Some(end) = part.find('"') else {
                continue;
            };
            let link = &part[..end];
            let mut it = link.splitn(2, '/');
            let (Some(suite), Some(name)) = (it.next(), it.next()) else {
                continue;
            };
            if suite.is_empty()
                || name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-._".contains(c))
            {
                continue;
            }
            // trixie/stable is the MAIN repo (already searched locally).
            if suite == "trixie" || suite == "stable" {
                continue;
            }
            let entry = (suite.to_string(), name.to_string());
            if !res.contains(&entry) {
                res.push(entry);
            }
        }
    }
    res
}

/// Does the package exist in the AUR? None = unknown (RPC unreachable).
fn aur_exists(pkg: &str) -> Option<bool> {
    let json = aur_rpc(&format!(
        "https://aur.archlinux.org/rpc/v5/info/{}",
        urlenc(pkg)
    ));
    if json.is_empty() {
        return None;
    }
    Some(json.contains("\"Name\""))
}

/// Record a package as AUR-side (Chaotic-AUR counts) so `pkx -Qm` and
/// the AUR refresh in `pkx update` see it.
fn record_aur(pkg: &str) {
    if let Err(e) = std::fs::create_dir_all("/var/lib/zyvon") {
        eprintln!("pkx: {e}");
        return;
    }
    let Ok(existing) = std::fs::read_to_string(AUR_PKGS) else {
        let _ = std::fs::write(AUR_PKGS, format!("{pkg}\n"));
        return;
    };
    if !existing.lines().any(|l| l.trim() == pkg) {
        let _ = std::fs::write(AUR_PKGS, format!("{existing}{pkg}\n"));
    }
}

/// Install a prebuilt Chaotic-AUR package: download the .pkg.tar.zst from
/// the CDN and hand it to the zyvon pacman wrapper (`-U` converts the
/// Arch package to a .deb on the fly — the same bridge yay uses).
fn chaotic_install(pkg: &str, file: &str) -> bool {
    let Some(pacman_bin) = aur_backend() else {
        eprintln!("pkx: no pacman backend installed for Chaotic-AUR packages");
        return false;
    };
    let url = format!("https://cdn-mirror.chaotic.cx/chaotic-aur/x86_64/{file}");
    let dest = format!("/var/tmp/{file}");
    println!("[chaotic-aur] downloading {file}…");
    let mut downloaded = false;
    for _ in 0..3 {
        if run(&["curl", "-sfL", "--retry", "2", "--max-time", "600", "-o", &dest, &url], true) == 0 {
            downloaded = true;
            break;
        }
        eprintln!("pkx: Chaotic-AUR download failed — retrying");
    }
    let installed = downloaded
        && run(&[&pacman_bin, "-U", "--noconfirm", &dest], true) == 0
        && pkg_installed(pkg);
    let _ = std::fs::remove_file(&dest);
    if installed {
        record_aur(pkg);
    }
    installed
}

/// deb-get's package manifest (one package name per line, `#` = disabled).
/// Cached under /tmp for 10 minutes. deb-get is step 2 of the install
/// order: third-party Debian packages (GitHub releases, vendor repos).
fn debget_manifest() -> Option<String> {
    let cache = "/tmp/pkx-debget-manifest.txt";
    if let Ok(md) = std::fs::metadata(cache)
        && let Ok(modified) = md.modified()
        && let Ok(age) = std::time::SystemTime::now().duration_since(modified)
        && age.as_secs() < 600
        && let Ok(text) = std::fs::read_to_string(cache)
        && !text.is_empty()
    {
        return Some(text);
    }
    let (st, out) = capture(&[
        "curl",
        "-sfL",
        "--max-time",
        "30",
        "https://raw.githubusercontent.com/wimpysworld/deb-get/main/01-main/manifest",
    ]);
    if st == 0 && !out.trim().is_empty() {
        let _ = std::fs::write(cache, &out);
        return Some(out);
    }
    eprintln!("pkx: could not reach the deb-get manifest");
    None
}

/// Names in the deb-get manifest containing `q` (disabled `#` entries
/// are skipped).
fn debget_search(q: &str, manifest: &str) -> Vec<String> {
    let ql = q.to_lowercase();
    manifest
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with('#')
                && !l.starts_with("http")
                && l.to_lowercase().contains(&ql)
        })
        .take(20)
        .map(String::from)
        .collect()
}

/// Exact package name present in the deb-get manifest?
fn debget_exists(pkg: &str, manifest: &str) -> bool {
    manifest.lines().map(str::trim).any(|l| l == pkg)
}

/// Install via deb-get. When deb-get itself isn't installed, bootstrap it
/// first from its GitHub release (a small all-arch .deb, installed with
/// apt so its dependencies resolve), then run `deb-get install <pkg>`.
fn debget_install(pkg: &str) -> bool {
    if !find_in_path("deb-get") {
        println!("[deb-get] bootstrapping deb-get (third-party .deb installer)…");
        let (st, out) = capture(&[
            "curl",
            "-sfL",
            "--max-time",
            "30",
            "https://api.github.com/repos/wimpysworld/deb-get/releases/latest",
        ]);
        if st != 0 || out.is_empty() {
            eprintln!("pkx: could not reach the deb-get release page (network?)");
            return false;
        }
        let f = json_fields(&out, &["browser_download_url"]);
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
        let url = f[0]
            .iter()
            .find(|u| u.ends_with("_all.deb") || u.ends_with(&format!("_{arch}.deb")));
        let Some(url) = url else {
            eprintln!("pkx: no deb-get .deb asset in the latest release");
            return false;
        };
        let dest = "/var/tmp/deb-get.deb";
        let mut ok = false;
        for _ in 0..3 {
            if run(&["curl", "-sfL", "--retry", "2", "--max-time", "180", "-o", dest, url], true) == 0 {
                ok = true;
                break;
            }
            eprintln!("pkx: deb-get download failed — retrying");
        }
        if !ok || apt(&["install", dest]) != 0 || !find_in_path("deb-get") {
            let _ = std::fs::remove_file(dest);
            eprintln!("pkx: could not install deb-get itself");
            return false;
        }
        let _ = std::fs::remove_file(dest);
    }

    // deb-get refreshes its own manifest on demand; a failed refresh must
    // not prevent an install that may still be cached.
    let _ = run(&["deb-get", "update"], true);
    println!("[deb-get] installing {pkg}…");
    let mut cmd = Command::new("deb-get");
    cmd.args(["install", pkg]);
    if let Some((k, v)) = debget_env(stdin_is_tty()) {
        cmd.env(k, v);
    }
    let ok = match cmd.status() {
        Ok(st) => st.code() == Some(0),
        Err(e) => {
            eprintln!("pkx: failed to run deb-get: {e}");
            false
        }
    };
    // The app's own package may have added a second definition of the
    // repository deb-get just added (Warp, TeamViewer).
    fix_apt_sources();
    // (made for another release: a library Debian 13 does not have)
    ok && pkg_installed(pkg) || debfile::rescue(pkg)
}

/// Packages that need a second dpkg architecture: Debian's Steam depends
/// on steam-libs-i386 (32-bit games), which apt cannot even consider until
/// dpkg knows i386 ("pkx -i steam" failed as "not in Debian or the AUR").
fn foreign_arch_for(pkg: &str) -> Option<&'static str> {
    match pkg {
        "steam-installer" | "steam-libs-i386" => Some("i386"),
        _ => None,
    }
}

/// Add a dpkg architecture (once) and refresh the lists for it.
fn ensure_foreign_arch(arch: &str) -> bool {
    let (_, out) = capture(&["dpkg", "--print-foreign-architectures"]);
    if out.lines().any(|l| l.trim() == arch) {
        return true;
    }
    println!("[prep] adding the {arch} architecture (32-bit libraries)…");
    run(&["dpkg", "--add-architecture", arch], true) == 0 && apt_update() == 0
}

/// deb-get asks before it installs an app with a licence to accept
/// (Chrome, …). With nobody at a terminal that question reads end-of-file,
/// counts as "no", and the install failed; deb-get skips it under
/// DEBIAN_FRONTEND=noninteractive — the install command is the consent, as
/// with apt -y. At a terminal the user is asked, as deb-get intends.
fn debget_env(tty: bool) -> Option<(&'static str, &'static str)> {
    (!tty).then_some(("DEBIAN_FRONTEND", "noninteractive"))
}

/// Map a command token to an operation (pure — unit-tested, used by main).
fn classify(cmd: &str) -> &'static str {
    match cmd {
        "-S" | "-i" | "install" | "i" | "add" => "install",
        "-Sy" | "-iy" => "install-refresh",
        "-Syu" | "-iyu" | "-yu" | "up" | "full-upgrade" | "dist-upgrade" => "full-update",
        "-y" | "refresh" => "refresh",
        "-u" | "-Su" | "upgrade" => "upgrade",
        "-Ss" | "-s" | "search" | "find" => "search",
        "-Qs" | "-ls" => "search-installed",
        "-Si" | "info" | "show" | "in" => "info",
        "-Qi" | "-li" => "info-installed",
        "-R" | "-r" | "remove" | "rm" | "del" => "remove",
        "-Rns" | "-rns" | "purge" => "purge",
        "-Q" | "-l" | "installed" => "list",
        "-Qm" | "-lm" => "list-aur",
        "-U" => "local-install",
        "-V" | "-v" | "--version" | "version" => "version",
        "-h" | "--help" | "help" => "help",
        "clean" => "clean",
        _ => "unknown",
    }
}

/// apt-family verbs pkx doesn't special-case run straight through, so any
/// apt/apt-get/apt-cache/apt-mark command works exactly like before:
/// `pkx update`, `pkx autopurge`, `pkx policy`, `pkx hold pkg`, …
fn apt_passthrough(args: &[String]) -> Option<i32> {
    enum Tool { AptGet, AptCache, Apt, AptMark }
    let verb = args.first()?.as_str();
    let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let (tool, mut argv): (Tool, Vec<&str>) = match verb {
        "update" => (Tool::AptGet, vec!["update"]),
        "full-upgrade" | "dist-upgrade" => (Tool::AptGet, vec!["dist-upgrade"]),
        "check" => (Tool::AptGet, vec!["check"]),
        "download" => (Tool::AptGet, vec!["download"]),
        "source" => (Tool::AptGet, vec!["source"]),
        "build-dep" => (Tool::AptGet, vec!["build-dep"]),
        "changelog" => (Tool::AptGet, vec!["changelog"]),
        "satisfy" | "satisfies" => (Tool::AptGet, vec!["satisfies"]),
        "autoclean" => (Tool::AptGet, vec!["autoclean"]),
        "autopurge" => (Tool::AptGet, vec!["autopurge"]),
        "autoremove" => (Tool::AptGet, vec!["autoremove"]),
        "reinstall" => (Tool::AptGet, vec!["install", "--reinstall"]),
        "dselect-upgrade" => (Tool::AptGet, vec!["dselect-upgrade"]),
        "showpkg" | "depends" | "rdepends" | "madison" | "pkgnames" | "dump"
        | "dumpavail" | "stats" | "unmet" | "dotty" | "xvcg" | "showsrc" => {
            (Tool::AptCache, vec![verb])
        }
        "policy" | "list" | "edit-sources" => (Tool::Apt, vec![verb]),
        "hold" | "unhold" | "auto" | "manual" | "markauto" | "unmarkauto"
        | "showauto" | "showmanual" | "showholds" | "minimize-manual" => {
            (Tool::AptMark, vec![verb])
        }
        _ => return None,
    };
    argv.extend(rest.iter().copied());
    let mutating = matches!(
        verb,
        "update" | "full-upgrade" | "dist-upgrade" | "build-dep" | "satisfy" | "satisfies"
            | "autopurge" | "autoremove" | "autoclean" | "edit-sources" | "reinstall"
            | "dselect-upgrade" | "hold" | "unhold"
            | "auto" | "manual" | "markauto" | "unmarkauto"
    );
    if mutating && !is_root() {
        reexec_root();
    }
    let code = match tool {
        Tool::AptGet => apt(&argv),
        Tool::AptCache => {
            let mut full = vec!["apt-cache"];
            full.extend(argv);
            run(&full, false)
        }
        Tool::Apt => {
            let mut full = vec!["apt"];
            full.extend(argv);
            run(&full, false)
        }
        Tool::AptMark => {
            let mut full = vec!["apt-mark"];
            full.extend(argv);
            run(&full, true)
        }
    };
    Some(code)
}

fn main() {
    // Unix convention: die silently with SIGPIPE when the output pipe
    // closes (e.g. `pkx list | head`). Rust ignores SIGPIPE by default and
    // would panic on the broken pipe instead.
    unsafe {
        libc_signal(SIGPIPE, SIG_DFL);
    }

    // (its arguments are file and package names, not options)
    if env::args().nth(1).as_deref() == Some("lib") {
        if !is_root() {
            reexec_root();
        }
        libs::cmd(&env::args().skip(2).collect::<Vec<_>>());
    }
    let args: Vec<String> = normalize_args(env::args().skip(1).collect());
    if args.is_empty() {
        usage();
        return;
    }
    let (cmd, rest) = (canon_sync(args[0].as_str()), &args[1..]);
    let mut op = classify(cmd);
    // `pkx list --upgradable`, `pkx list 'lib*'`: apt's list, untouched.
    // `pkx -Q bash`, `pkx -Qm --foreign`: pacman's query, untouched.
    let list_extra = rest.iter().any(|a| a != "--aur" && a != "-a");
    if (op == "list" || op == "list-aur") && list_extra {
        op = if cmd.starts_with('-') { "pacman" } else { "apt-list" };
    }
    if op == "unknown" && is_pacman_op(cmd) {
        op = "pacman";
    }
    root_for(op);
    match op {
        "install" => cmd_install(rest),
        "install-refresh" => cmd_install_flags(rest, true),
        "full-update" => cmd_update(rest),
        "refresh" => cmd_refresh(rest),
        "upgrade" => cmd_upgrade(rest),
        "search" => cmd_search(rest),
        "search-installed" => cmd_search_installed(rest),
        "info" => cmd_info(rest),
        "info-installed" => cmd_info_installed(rest),
        "remove" => cmd_remove(rest),
        "purge" => cmd_remove_purge(rest),
        "list" => cmd_list(rest),
        "list-aur" => cmd_list_aur(rest),
        "local-install" => cmd_local_install(rest),
        "version" => println!("pkx {VERSION}"),
        "help" => usage(),
        "clean" => cmd_clean(rest),
        "pacman" => pacman_passthrough(&args),
        "apt-list" => {
            let mut argv = vec!["apt", "list"];
            argv.extend(rest.iter().map(String::as_str));
            exit(run(&argv, false));
        }
        _ => {
            if let Some(code) = apt_passthrough(&args) {
                exit(code);
            }
            eprintln!("pkx: unknown command '{cmd}'");
            usage();
            exit(2);
        }
    }
}

/// Keep stdout flushing for line-buffered piping (fastfetch-style UX).
#[allow(dead_code)]
fn _flush() {
    let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
    #[test]
    fn step_line_fills_by_share() {
        assert_eq!(super::step_line(0, 4, "a"), "==> [....................] (1/4) a");
        assert_eq!(super::step_line(2, 4, "c"), "==> [##########..........] (3/4) c");
        assert_eq!(super::step_line(0, 1, "x"), "==> [....................] (1/1) x");
    }

    use super::*;

    #[test]
    fn zyvon_extras_only_match_plain_names() {
        let dir = std::env::temp_dir().join(format!("pkx-extras-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("duxdm.sh"), "#!/bin/sh\n").unwrap();
        let d = dir.to_str().unwrap();
        assert_eq!(zyvon_extra_in(d, "duxdm"), Some(format!("{d}/duxdm.sh")));
        assert_eq!(zyvon_extra_in(d, "sl"), None);
        assert_eq!(zyvon_extra_in(d, "../duxdm"), None);
        assert_eq!(zyvon_extra_in(d, "duxdm.deb"), None);
        assert_eq!(zyvon_extra_in(d, "Duxdm"), None);
        assert_eq!(zyvon_extra_in(d, ""), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn apt_sources_conflicts() {
        let err = "E: Conflicting values set for option Signed-By regarding source https://releases.warp.dev/linux/deb/ stable: /usr/share/keyrings/warp-terminal-archive-keyring.gpg != /etc/apt/trusted.gpg.d/warpdotdev.gpg\nE: The list of sources could not be read.\n";
        assert_eq!(apt_conflict_uris(err), vec!["https://releases.warp.dev/linux/deb".to_string()]);
        assert!(apt_conflict_uris("W: Target Packages is configured multiple times\n").is_empty());

        let uri = "https://releases.warp.dev/linux/deb";
        let debget = "Types: deb\nURIs: https://releases.warp.dev/linux/deb\nSuites: stable\nComponents: main\nArchitectures: amd64\nSigned-By: /usr/share/keyrings/warp-terminal-archive-keyring.gpg\n";
        let vendor = "### THIS FILE IS AUTOMATICALLY CONFIGURED ###\n# You may comment out this entry.\n\nTypes: deb\nURIs: https://releases.warp.dev/linux/deb/\nSuites: stable\nComponents: main\nSigned-By: /etc/apt/trusted.gpg.d/warpdotdev.gpg\n";
        assert_eq!(sources_entry(debget, uri, true).as_deref(), Some("/usr/share/keyrings/warp-terminal-archive-keyring.gpg"));
        assert_eq!(sources_entry(vendor, uri, true).as_deref(), Some("/etc/apt/trusted.gpg.d/warpdotdev.gpg"));
        assert_eq!(sources_entry(debget, "https://example.org/deb", true), None);

        // Switched off: the stanza says Enabled: no and no longer counts.
        let off = sources_disable(debget, uri, true, "pkx switched this off");
        assert!(off.starts_with("# pkx switched this off\n\n"));
        assert!(off.contains("Enabled: no\nTypes: deb\n"));
        assert_eq!(sources_entry(&off, uri, true), None);
        // Only the stanza for that repository; another one stays on.
        let two = format!("{debget}\nTypes: deb\nURIs: https://example.org/deb\nSuites: x\nComponents: main\nEnabled: yes\n");
        let off2 = sources_disable(&two, uri, true, "off");
        assert_eq!(sources_entry(&off2, uri, true), None);
        assert_eq!(sources_entry(&off2, "https://example.org/deb", true).as_deref(), Some(""));

        // One-line format, with options.
        let list = "deb [arch=amd64 signed-by=/usr/share/keyrings/x.gpg] https://releases.warp.dev/linux/deb stable main\ndeb https://example.org/deb x main\n";
        assert_eq!(sources_entry(list, uri, false).as_deref(), Some("/usr/share/keyrings/x.gpg"));
        let off3 = sources_disable(list, uri, false, "off");
        assert_eq!(sources_entry(&off3, uri, false), None);
        assert!(sources_entry(&off3, "https://example.org/deb", false).is_some());

        // The vendor's own file stays over deb-get's copy, a file whose key
        // is there over one whose key is not, a base list over everything.
        let t = std::time::UNIX_EPOCH;
        let later = t + std::time::Duration::from_secs(60);
        let def = |path: &str, extra, key_missing, debget, modified| SourceDef {
            path: path.into(),
            extra,
            key_missing,
            debget,
            modified,
        };
        let defs = [def("dg", true, false, true, later), def("vendor", true, false, false, t)];
        assert_eq!(defs[sources_keeper(&defs)].path, "vendor");
        let defs = [def("dg", true, false, true, t), def("vendor", true, true, false, t)];
        assert_eq!(defs[sources_keeper(&defs)].path, "dg");
        let defs = [def("a", true, false, false, t), def("base", false, true, false, t)];
        assert_eq!(defs[sources_keeper(&defs)].path, "base");
        let defs = [def("old", true, false, false, t), def("new", true, false, false, later)];
        assert_eq!(defs[sources_keeper(&defs)].path, "new");
    }

    #[test]
    fn successors_and_gone_names() {
        assert_eq!(successor("ntop").map(|s| s.0), Some("ntopng"));
        assert_eq!(successor("youtube-dl").map(|s| s.0), Some("yt-dlp"));
        assert_eq!(successor("vscode").map(|s| s.0), Some("code"));
        assert_eq!(successor("google-chrome").map(|s| s.0), Some("google-chrome-stable"));
        assert_eq!(successor("ntopng"), None);
        assert_eq!(successor("sl"), None);
        // firefox and fd come from deb-get under their own names.
        assert_eq!(successor("firefox"), None);
        assert_eq!(successor("fd"), None);
        assert!(gone("python2").is_some());
        assert!(gone("python3").is_none());
        assert!(gone("skype").is_some_and(|w| w.contains("Teams")));
        assert_eq!(successor("steam").map(|s| s.0), Some("steam-installer"));
        assert_eq!(foreign_arch_for("steam-installer"), Some("i386"));
        assert_eq!(foreign_arch_for("firefox-esr"), None);
        assert!(nvidia_changed("620.70.10\n", "620.85.02\n"));
        assert!(!nvidia_changed("620.70.10\n", "620.70.10"));
        assert!(!nvidia_changed("620.70.10\n", ""));
        // Arch's names for the driver, which zyvon-driver installs.
        for n in ["nvidia", "nvidia-open", "nvidia-dkms", "nvidia-open-dkms"] {
            assert_eq!(successor(n).map(|s| s.0), Some("nvidia-driver"), "{n}");
        }
        assert!(provides_name("fortune", "fortune"));
        assert!(provides_name("cookie, fortune (= 1:1.99)", "fortune"));
        assert!(!provides_name("fortune-mod, fortunes", "fortune"));
        assert!(!provides_name("", "fortune"));
        // Vendor apps under their deb-get names.
        assert_eq!(successor("vscodium").map(|s| s.0), Some("codium"));
        assert_eq!(successor("vivaldi").map(|s| s.0), Some("vivaldi-stable"));
        assert_eq!(successor("microsoft-edge").map(|s| s.0), Some("microsoft-edge-stable"));
        // No successor points at another renamed or gone name, and every
        // old name is listed once.
        for (i, (old, new, _)) in SUCCESSORS.iter().enumerate() {
            assert!(successor(new).is_none(), "{new} is renamed again");
            assert!(gone(new).is_none(), "{new} is gone");
            assert!(!SUCCESSORS[..i].iter().any(|(o, _, _)| o == old), "{old} twice");
        }
    }

    #[test]
    fn package_lists_age() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(100 * 86400);
        let days = |d: u64| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(d * 86400));
        assert!(!lists_stale(now, days(99), days(10)), "the stamp decides");
        assert!(lists_stale(now, days(80), days(99)), "an old stamp is stale");
        assert!(!lists_stale(now, None, days(98)));
        assert!(lists_stale(now, None, days(50)));
        assert!(!lists_stale(now, None, days(200_000)), "a future index time is not stale");
        assert!(lists_stale(now, None, None));
    }

    #[test]
    fn a_full_disk_stops_with_the_reason() {
        let free = |p: &str| match p {
            "/" => Some(5000),
            "/var" => Some(12),
            _ => None,
        };
        assert_eq!(
            low_space(&SPACE_PATHS, free).as_deref(),
            Some("the disk is full (/var: 12 MB free)")
        );
        assert_eq!(low_space(&SPACE_PATHS, |_| Some(LOW_SPACE_MB)), None);
        assert_eq!(low_space(&SPACE_PATHS, |_| None), None, "an unreadable path is not full");
        assert!(free_mb("/").is_some(), "statvfs works");
        assert!(no_space_message(
            "E: You don't have enough free space in /var/cache/apt/archives/."
        ));
        assert!(no_space_message(
            "E: Write error - write (28: No space left on device)"
        ));
        assert!(!no_space_message("E: Unable to locate package nothere"));
    }

    #[test]
    fn update_installs_new_kernels_and_tells_zyvon_update() {
        assert_eq!(UPDATE_UPGRADE, ["upgrade", "--with-new-pkgs"]);
        assert_eq!(release_layer_env(true), Some(("ZYVON_APT_DONE", "1")));
        assert_eq!(release_layer_env(false), None);
    }

    #[test]
    fn search_ranks_names_before_descriptions() {
        assert_eq!(search_rank("ntop", "ntop"), 0);
        assert_eq!(search_rank("aur/ntop", "ntop"), 0);
        assert_eq!(search_rank("ntopng", "ntop"), 1);
        assert_eq!(search_rank("sntop", "ntop"), 2);
        assert_eq!(search_rank("darkstat", "ntop"), 3);
        let lines = vec![
            "darkstat                 network traffic analyzer".to_string(),
            "sntop                    connectivity poller".to_string(),
            "aur/ntopng-bin 6.7 x".to_string(),
            "ntop                     the probe".to_string(),
            "gccrs-14                 GNU Rust compiler".to_string(),
        ];
        let r = rank_lines(lines, "ntop");
        let names: Vec<&str> = r.iter().map(|l| l.split_whitespace().next().unwrap()).collect();
        assert_eq!(names, ["ntop", "aur/ntopng-bin", "sntop", "darkstat", "gccrs-14"]);
    }

    #[test]
    fn extra_description_is_the_second_line() {
        let dir = std::env::temp_dir().join(format!("pkx-desc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.sh");
        std::fs::write(&f, "#!/bin/sh\n# x — does things\nset -e\n").unwrap();
        assert_eq!(zyvon_extra_desc(f.to_str().unwrap()), "x — does things");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn urlenc_basic() {
        assert_eq!(urlenc("neofetch"), "neofetch");
        assert_eq!(urlenc("a b+c"), "a%20b%2Bc");
        assert_eq!(urlenc("vim-lua"), "vim-lua");
    }

    #[test]
    fn json_fields_strings_and_numbers() {
        let json = r#"{"resultcount":2,"results":[
            {"Name":"pkg-a","Version":"1.2.3-1","Description":"hello world","NumVotes":42,"OutOfDate":null},
            {"Name":"pkg-b","Version":"2.0","Description":"has \"quotes\" and, commas","NumVotes":7,"URL":"https://x.example/a?b=c"}
        ]}"#;
        let f = json_fields(json, &["Name", "Version", "Description", "NumVotes"]);
        assert_eq!(f[0], vec!["pkg-a", "pkg-b"]);
        assert_eq!(f[1], vec!["1.2.3-1", "2.0"]);
        assert_eq!(f[2], vec!["hello world", "has \"quotes\" and, commas"]);
        assert_eq!(f[3], vec!["42", "7"]);
    }

    #[test]
    fn json_fields_missing_keys() {
        let json = r#"{"results":[{"Name":"x"}]}"#;
        let f = json_fields(json, &["Name", "Version"]);
        assert_eq!(f[0], vec!["x"]);
        assert!(f[1].is_empty());
    }

    #[test]
    fn json_fields_garbage() {
        assert!(json_fields("not json at all", &["Name"])[0].is_empty());
        assert!(json_fields("", &["Name"])[0].is_empty());
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn opts_split_apt_pacman_names() {
        let p = parse_opts(&s(&[
            "--no-install-recommends", "-t", "trixie-backports", "foo", "--needed",
            "--overwrite", "/usr/*", "-o", "Acquire::Retries=3", "bar=1.0",
        ]));
        assert_eq!(p.names, s(&["foo", "bar=1.0"]));
        assert_eq!(
            p.apt,
            s(&["--no-install-recommends", "-t", "trixie-backports", "-o", "Acquire::Retries=3"])
        );
        assert_eq!(p.pacman, s(&["--needed", "--overwrite", "/usr/*"]));
        assert_eq!(parse_opts(&s(&["--", "-weird"])).names, s(&["-weird"]));
    }

    #[test]
    fn leading_apt_options_move_behind_the_verb() {
        assert_eq!(
            normalize_args(s(&["-y", "--no-install-recommends", "install", "foo"])),
            s(&["install", "-y", "--no-install-recommends", "foo"])
        );
        assert_eq!(
            normalize_args(s(&["-t", "trixie-backports", "install", "foo"])),
            s(&["install", "-t", "trixie-backports", "foo"])
        );
        // pacman ops and plain refresh stay as typed
        assert_eq!(normalize_args(s(&["-Ss", "install"])), s(&["-Ss", "install"]));
        assert_eq!(normalize_args(s(&["-y"])), s(&["-y"]));
        assert_eq!(normalize_args(s(&["install", "foo"])), s(&["install", "foo"]));
    }

    #[test]
    fn pacman_ops_and_sync_canon() {
        for t in ["-Sw", "-Sc", "-Rs", "-Qo", "-Qdt", "-Qua", "-D", "-T", "-U"] {
            assert!(is_pacman_op(t), "{t}");
        }
        for t in ["-y", "--needed", "-t", "-", "-S1"] {
            assert!(!is_pacman_op(t), "{t}");
        }
        assert_eq!(canon_sync("-Syyu"), "-Syu");
        assert_eq!(canon_sync("-Suy"), "-Syu");
        assert_eq!(canon_sync("-Syy"), "-Sy");
        assert_eq!(canon_sync("-Sw"), "-Sw");
        assert!(apt_only_name("foo=1.2") && apt_only_name("foo/trixie") && apt_only_name("x.deb"));
        assert!(!apt_only_name("foo"));
    }

    #[test]
    fn classify_pacman_shortcuts() {
        assert_eq!(classify("-S"), "install");
        assert_eq!(classify("-i"), "install");
        assert_eq!(classify("install"), "install");
        assert_eq!(classify("-Sy"), "install-refresh");
        assert_eq!(classify("-iy"), "install-refresh");
        assert_eq!(classify("-Syu"), "full-update");
        assert_eq!(classify("-iyu"), "full-update");
        assert_eq!(classify("-yu"), "full-update");
        assert_eq!(classify("-y"), "refresh");
        assert_eq!(classify("-u"), "upgrade");
        assert_eq!(classify("-Su"), "upgrade");
        assert_eq!(classify("-Ss"), "search");
        assert_eq!(classify("-s"), "search");
        assert_eq!(classify("-Qs"), "search-installed");
        assert_eq!(classify("-Si"), "info");
        assert_eq!(classify("-Qi"), "info-installed");
        assert_eq!(classify("-R"), "remove");
        assert_eq!(classify("-Rns"), "purge");
        assert_eq!(classify("-Q"), "list");
        assert_eq!(classify("-Qm"), "list-aur");
        assert_eq!(classify("-U"), "local-install");
        assert_eq!(classify("-V"), "version");
        assert_eq!(classify("--help"), "help");
        assert_eq!(classify("garbage"), "unknown");
    }

    #[test]
    fn chaotic_index_parsing() {
        // Multi-line AND minified (the real index is one HTML line).
        let html = r#"<a href="neofetch-7.1.0-1-x86_64.pkg.tar.zst">x</a>
<a href="neofetch-git-r234.a-b-x86_64.pkg.tar.zst">x</a>
<a href="other-1.0-1-any.pkg.tar.xz">x</a>
<a href="nothing-1.0-1-x86_64.pkg.tar.zst.sig">x</a>"#;
        let minified = html.replace('\n', "");
        for doc in [html, minified.as_str()] {
            let hits = chaotic_search("neofetch", doc);
            assert_eq!(hits.len(), 2);
            assert!(hits.iter().any(|h| h == "neofetch-7.1.0-1-x86_64"));
            assert!(hits.iter().any(|h| h == "neofetch-git-r234.a-b-x86_64"));
            assert_eq!(chaotic_search("zzz-missing", doc).len(), 0);

            assert_eq!(
                chaotic_file("neofetch", doc),
                Some("neofetch-7.1.0-1-x86_64.pkg.tar.zst".to_string())
            );
            // Exact name match only: a prefix of another package must not
            // accidentally install something else.
            assert_eq!(chaotic_file("neofetch-g", doc), None);
            assert_eq!(
                chaotic_file("other", doc),
                Some("other-1.0-1-any.pkg.tar.xz".to_string())
            );
            assert_eq!(chaotic_file("absent", doc), None);
        }
    }

    #[test]
    fn debget_manifest_parsing() {
        let manifest = "#alduin\nneofetch\nactivitywatch\nhttps://raw.githubusercontent.com/header-line\n#comment\n";
        assert_eq!(debget_exists("neofetch", manifest), true);
        assert_eq!(debget_exists("alduin", manifest), false); // disabled
        assert_eq!(debget_exists("absent", manifest), false);
        let hits = debget_search("watch", manifest);
        assert_eq!(hits, vec!["activitywatch".to_string()]);
        assert!(debget_search("absent", manifest).is_empty());
        // The URL header line must never match as a package.
        assert!(debget_search("raw.githubusercontent", manifest).is_empty());
    }

    #[test]
    fn debget_licence_question_without_a_terminal() {
        // No terminal: deb-get must not ask (the answer would be EOF = no).
        assert_eq!(debget_env(false), Some(("DEBIAN_FRONTEND", "noninteractive")));
        // At a terminal the user answers deb-get's question.
        assert_eq!(debget_env(true), None);
    }

    #[test]
    fn vendor_apps_have_their_aur_name() {
        // Every renamed vendor app the AUR knows under another name.
        for (typed, deb) in [("chrome", "google-chrome-stable"), ("vscode", "code"), ("spotify", "spotify-client"), ("brave", "brave-browser")] {
            assert_eq!(successor(typed).map(|(n, _)| n), Some(deb));
            assert_ne!(aur_name(deb), deb, "{deb} needs an AUR name");
        }
        assert_eq!(aur_name("google-chrome-stable"), "google-chrome");
        assert_eq!(aur_name("code"), "visual-studio-code-bin");
        // Everything else keeps its name.
        assert_eq!(aur_name("yay"), "yay");
        assert_eq!(aur_name("ntopng"), "ntopng");
    }
}
