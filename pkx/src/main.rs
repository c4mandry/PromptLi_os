//! pkx — the one fast package installer for zyvun OS.
//!
//! One command for everything: Debian packages (apt), AUR packages
//! (built with makedeb through the zyvun pacman wrapper, which is what
//! makes `yay`/`paru` work natively too), and — as a last resort — the
//! prebuilt Chaotic-AUR repo. Search covers Debian + AUR in parallel, then
//! falls back to Chaotic-AUR and the other Debian suites on
//! packages.debian.org. Everything else delegates to the backend that owns
//! it — pkx is the single fast entry point.
//!
//! Commands (all have short aliases):
//!   pkx search <query>     apt + AUR in parallel
//!   pkx install <pkg...>   apt first, AUR when the package isn't in Debian
//!   pkx remove <pkg...>    remove packages
//!   pkx update             apt update+upgrade, then refresh AUR packages
//!   pkx list [--aur]       installed packages (* = built from AUR)
//!   pkx info <pkg>         package details
//!
//! Only std — no async runtime, no config files, starts instantly.

use std::env;
use std::io::Write;
use std::process::{exit, Command, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const AUR_PKGS: &str = "/var/lib/zyvun/aur-pkgs";
/// Legacy location from pre-rename releases (still read, merged).
const AUR_PKGS_LEGACY: &str = "/var/lib/promptli/aur-pkgs";

fn usage() {
    println!(
        "pkx {VERSION} — one fast package installer for zyvun OS\n\
\n\
Everything installs through one command, tried in this order:\n\
  1. apt       Debian packages (main + whatever suites are enabled)\n\
  2. pacman    AUR packages, built with makedeb (yay/paru work natively too)\n\
  3. deb-get   third-party Debian packages (GitHub releases, vendor repos;\n\
               deb-get itself is installed on the fly when needed)\n\
  4. yay       prebuilt Chaotic-AUR packages (converted to .deb on install)\n\
\n\
Usage: pkx <command> [args]\n\
\n\
Pacman-style flags (single dash, combinable):\n\
  -S, -i <pkg...>        install (steps 1→4 above)\n\
  -Sy, -iy <pkg...>      refresh the package lists, then install\n\
  -Syu, -iyu, -yu        full update: refresh lists, upgrade packages,\n\
                         rebuild AUR packages (+ install <pkg...> if given)\n\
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
\n\
Long commands (same things):\n\
  install | search | remove | purge | update | upgrade | refresh | list\n\
  info | clean\n\
\n\
Examples:\n\
  pkx install neofetch      Debian first; builds from the AUR when Debian\n\
                            doesn't have it\n\
  pkx search \"video editor\"   searches everything, in the order above\n\
  pkx -Syu                  full system update (same as apt upgrade +\n\
                            pacman -Syu, plus AUR rebuilds)\n\
  pkx -Qs zsh               which installed packages mention zsh\n\
  pkx -Qi bash              everything dpkg knows about bash\n\
  pkx -Rns zoom             remove zoom, its config, and now-unused deps\n\
  pkx -U ./app.deb          install a downloaded .deb with deps resolved\n\
  pkx -Qm                   what came from outside Debian (AUR/Chaotic)\n\
  pkx update                alias for -Syu\n\
\n\
Root is used automatically where required (install/remove/update);\n\
search/list/info run unprivileged.\n\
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
}

const SIGPIPE: i32 = 13;
const SIG_DFL: usize = 0;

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

/// Is the AUR backend available? Only the zyvun pacman wrapper counts —
/// a real Arch pacman on a Debian base would fail with empty repositories
/// (its -V banner names the zyvun OS wrapper; the wrapper also lives at
/// /usr/local/bin, ahead of the real /usr/bin/pacman on PATH).
fn aur_backend() -> Option<String> {
    let candidates = ["/usr/local/bin/pacman", "pacman"];
    for c in candidates {
        let Ok(out) = Command::new(c).arg("-V").output() else {
            continue;
        };
        let banner = String::from_utf8_lossy(&out.stdout);
        if banner.contains("zyvun OS wrapper") || banner.contains("promptLi OS wrapper") {
            return Some(c.to_string());
        }
    }
    None
}

fn pkg_in_apt(pkg: &str) -> bool {
    Command::new("apt-cache")
        .args(["show", pkg])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn pkg_installed(pkg: &str) -> bool {
    Command::new("dpkg")
        .args(["-s", pkg])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn aur_installed() -> Vec<String> {
    // Merge the current list with the legacy pre-rename one so machines
    // updating from a promptli release keep their AUR package tracking.
    let mut out: Vec<String> = Vec::new();
    for path in [AUR_PKGS, AUR_PKGS_LEGACY] {
        if let Ok(t) = std::fs::read_to_string(path) {
            for l in t.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if !out.iter().any(|e| e == l) {
                    out.push(l.to_string());
                }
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
    if args.is_empty() {
        eprintln!("pkx: search needs a query");
        exit(2);
    }
    let q = args.join(" ");
    // apt and AUR in parallel — two threads, whichever finishes first prints first.
    let q_apt = q.clone();
    let apt_handle = std::thread::spawn(move || {
        let (_, out) = capture(&["apt-cache", "search", "--names-only", &q_apt]);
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

    let apt_out = apt_handle.join().unwrap_or_default();
    if !apt_out.trim().is_empty() {
        println!("[apt] {}", q);
        for line in apt_out.lines() {
            // apt-cache output: "pkg - description"
            if let Some((name, desc)) = line.split_once(" - ") {
                println!("{:<24} {}", name, desc);
            } else {
                println!("{line}");
            }
        }
        println!();
    }
    let aur_out = aur_handle.join().unwrap_or_default();
    if !aur_out.trim().is_empty() {
        println!("[AUR] {}", q);
        print!("{aur_out}");
        println!();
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

fn cmd_install(args: &[String]) {
    cmd_install_flags(args, false);
}

/// Install, optionally refreshing the package lists first (`pkx -Sy pkg`).
fn cmd_install_flags(args: &[String], refresh: bool) {
    if args.is_empty() {
        eprintln!("pkx: install needs at least one package name");
        exit(2);
    }
    if refresh && run(&["apt-get", "update"], true) != 0 {
        eprintln!("pkx: apt update failed");
        exit(1);
    }
    let mut failed = false;
    for pkg in args {
        if pkg_installed(pkg) {
            println!("[ok] {pkg} is already installed");
            continue;
        }
        if pkg_in_apt(pkg) {
            println!("[apt] installing {pkg}…");
            if run(&["apt-get", "install", "-y", pkg], true) != 0 {
                eprintln!("pkx: apt failed to install {pkg}");
                failed = true;
            }
        } else {
            // Not in Debian. Order: AUR (build), then Chaotic-AUR
            // (prebuilt) as the last resort. When the AUR RPC is
            // unreachable, fall back to a direct build attempt — a
            // transient network failure must not change behavior.
            match aur_exists(pkg) {
                Some(true) | None => {
                    if let Some(pacman_bin) = aur_backend() {
                        // Not in Debian: build from the AUR through the
                        // zyvun pacman wrapper (makedeb). It already
                        // handles retries, dep mapping, non-root builds
                        // and the install verification.
                        println!(
                            "[AUR] {pkg} is not in the Debian repos — building via pacman/makedeb…"
                        );
                        if run(&[&pacman_bin, "-S", "--noconfirm", pkg], true) != 0 {
                            eprintln!("pkx: AUR build failed for {pkg}");
                            failed = true;
                        }
                    } else {
                        eprintln!(
                            "pkx: '{pkg}' not found in Debian and no AUR backend \
(zyvun pacman wrapper) is installed"
                        );
                        failed = true;
                    }
                }
                Some(false) => {
                    // 3. deb-get: third-party Debian packages (GitHub
                    //    releases, vendor repos).
                    let manifest = debget_manifest();
                    let in_debget = manifest
                        .as_deref()
                        .map(|m| debget_exists(pkg, m))
                        .unwrap_or(false);
                    if in_debget {
                        println!(
                            "[deb-get] {pkg} is not in Debian or the AUR — \
installing the third-party Debian package…"
                        );
                        if !debget_install(pkg) {
                            eprintln!("pkx: deb-get install failed for {pkg}");
                            failed = true;
                        }
                    } else {
                        // 4. yay: the prebuilt Chaotic-AUR repo (last
                        //    resort).
                        let hit = chaotic_index()
                            .as_deref()
                            .and_then(|html| chaotic_file(pkg, html));
                        match hit {
                            Some(file) => {
                                println!(
                                    "[chaotic-aur] {pkg} is not in Debian, the AUR or \
deb-get — installing the prebuilt package…"
                                );
                                if !chaotic_install(pkg, &file) {
                                    eprintln!("pkx: Chaotic-AUR install failed for {pkg}");
                                    failed = true;
                                }
                            }
                            None => {
                                eprintln!(
                                    "pkx: '{pkg}' not found anywhere (apt, AUR, deb-get, Chaotic-AUR)"
                                );
                                failed = true;
                            }
                        }
                    }
                }
            }
        }
    }
    if failed {
        exit(1);
    }
}

fn cmd_remove(args: &[String]) {
    if args.is_empty() {
        eprintln!("pkx: remove needs at least one package name");
        exit(2);
    }
    let mut argv: Vec<&str> = vec!["apt-get", "remove", "-y"];
    argv.extend(args.iter().map(String::as_str));
    exit(run(&argv, true));
}

/// `pkx -y` — refresh the package lists only.
fn cmd_refresh(_args: &[String]) {
    if run(&["apt-get", "update"], true) != 0 {
        eprintln!("pkx: apt update failed");
        exit(1);
    }
    println!("[ok] package lists refreshed");
}

/// `pkx -u` — upgrade installed packages (no list refresh).
fn cmd_upgrade(_args: &[String]) {
    if run(&["apt-get", "upgrade", "-y"], true) != 0 {
        eprintln!("pkx: apt upgrade failed");
        exit(1);
    }
    rebuild_aur();
}

/// `pkx -Syu [pkg...]` — refresh lists, upgrade everything, refresh AUR
/// builds, then install any extra packages that were asked for.
fn cmd_update(args: &[String]) {
    if run(&["apt-get", "update"], true) != 0 {
        eprintln!("pkx: apt update failed");
        exit(1);
    }
    if run(&["apt-get", "upgrade", "-y"], true) != 0 {
        eprintln!("pkx: apt upgrade failed");
        exit(1);
    }
    if !args.is_empty() {
        cmd_install(args);
    }
    rebuild_aur();
}

/// Rebuild AUR-installed packages so they track upstream versions.
fn rebuild_aur() {
    let pkgs = aur_installed();
    if pkgs.is_empty() {
        println!("[ok] system is up to date (no AUR packages installed)");
        return;
    }
    println!("[AUR] refreshing {} package(s)…", pkgs.len());
    if let Some(pacman_bin) = aur_backend() {
        for pkg in &pkgs {
            println!("[AUR] rebuilding {pkg}…");
            let _ = run(&[&pacman_bin, "-S", "--noconfirm", pkg], true);
        }
    }
    println!("[ok] update complete");
}

fn cmd_clean(_args: &[String]) {
    println!("Removing unneeded packages and cached archives…");
    if run(&["apt-get", "autoremove", "-y"], true) != 0 {
        eprintln!("pkx: autoremove failed");
        exit(1);
    }
    if run(&["apt-get", "clean"], true) != 0 {
        eprintln!("pkx: apt clean failed");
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
    let mut argv: Vec<&str> = vec!["apt-get", "remove", "--purge", "-y"];
    argv.extend(args.iter().map(String::as_str));
    if run(&argv, true) != 0 {
        eprintln!("pkx: remove failed");
        exit(1);
    }
    let _ = run(&["apt-get", "autoremove", "-y"], true);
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
    let st = if file.ends_with(".pkg.tar.zst") || file.ends_with(".pkg.tar.xz") {
        match aur_backend() {
            Some(pacman_bin) => run(&[&pacman_bin, "-U", "--noconfirm", file], true),
            None => {
                eprintln!("pkx: no pacman backend installed for AUR packages");
                1
            }
        }
    } else {
        // .deb or anything apt understands.
        run(&["apt-get", "install", "-y", file], true)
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
        if fname.ends_with(".pkg.tar.zst") || fname.ends_with(".pkg.tar.xz") {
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
    if let Err(e) = std::fs::create_dir_all("/var/lib/zyvun") {
        eprintln!("pkx: {e}");
        return;
    }
    for path in [AUR_PKGS, AUR_PKGS_LEGACY] {
        // Only keep the legacy file alive when it already exists (machines
        // updated from a promptli release) — don't recreate it otherwise.
        if path == AUR_PKGS_LEGACY && !std::path::Path::new(path).exists() {
            continue;
        }
        let Ok(existing) = std::fs::read_to_string(path) else {
            let _ = std::fs::write(path, format!("{pkg}\n"));
            continue;
        };
        if existing.lines().any(|l| l.trim() == pkg) {
            continue;
        }
        let _ = std::fs::write(path, format!("{existing}{pkg}\n"));
    }
}

/// Install a prebuilt Chaotic-AUR package: download the .pkg.tar.zst from
/// the CDN and hand it to the zyvun pacman wrapper (`-U` converts the
/// Arch package to a .deb on the fly — the same bridge yay uses).
fn chaotic_install(pkg: &str, file: &str) -> bool {
    let Some(pacman_bin) = aur_backend() else {
        eprintln!("pkx: no pacman backend installed for Chaotic-AUR packages");
        return false;
    };
    let url = format!("https://cdn-mirror.chaotic.cx/chaotic-aur/x86_64/{file}");
    let dest = format!("/tmp/{file}");
    println!("[chaotic-aur] downloading {file}…");
    let ok = run(
        &["curl", "-sfL", "--max-time", "300", "-o", &dest, &url],
        true,
    ) == 0 && run(&[&pacman_bin, "-U", "--noconfirm", &dest], true) == 0;
    let _ = std::fs::remove_file(&dest);
    if ok {
        record_aur(pkg);
    }
    ok
}

/// deb-get's package manifest (one package name per line, `#` = disabled).
/// Cached under /tmp for 10 minutes. deb-get is step 3 of the install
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
    let have_debget = Command::new("deb-get")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !have_debget {
        println!("[deb-get] bootstrapping deb-get (third-party .deb installer)…");
        let (st, out) = capture(&[
            "curl",
            "-sfL",
            "--max-time",
            "30",
            "https://api.github.com/repos/wimpysworld/deb-get/releases/latest",
        ]);
        if st != 0 || out.is_empty() {
            eprintln!("pkx: could not reach the deb-get release page");
            return false;
        }
        let f = json_fields(&out, &["browser_download_url"]);
        let Some(url) = f[0].iter().find(|u| u.ends_with("_all.deb")) else {
            eprintln!("pkx: no deb-get .deb in the latest release");
            return false;
        };
        let dest = "/tmp/deb-get.deb";
        if run(&["curl", "-sfL", "--max-time", "120", "-o", dest, url], true) != 0
            || run(&["apt-get", "install", "-y", dest], true) != 0
        {
            let _ = std::fs::remove_file(dest);
            return false;
        }
        let _ = std::fs::remove_file(dest);
    }
    println!("[deb-get] installing {pkg}…");
    run(&["deb-get", "install", pkg], true) == 0
}

/// Map a command token to an operation (pure — unit-tested, used by main).
fn classify(cmd: &str) -> &'static str {
    match cmd {
        "-S" | "-i" | "install" | "i" | "add" => "install",
        "-Sy" | "-iy" => "install-refresh",
        "-Syu" | "-iyu" | "-yu" | "update" | "upgrade" | "up" => "full-update",
        "-y" | "refresh" => "refresh",
        "-u" | "-Su" => "upgrade",
        "-Ss" | "-s" | "search" | "find" => "search",
        "-Qs" | "-ls" => "search-installed",
        "-Si" | "info" | "show" | "in" => "info",
        "-Qi" | "-li" => "info-installed",
        "-R" | "-r" | "remove" | "rm" | "del" => "remove",
        "-Rns" | "-rns" | "purge" => "purge",
        "-Q" | "-l" | "list" | "ls" => "list",
        "-Qm" | "-lm" => "list-aur",
        "-U" => "local-install",
        "-V" | "-v" | "--version" | "version" => "version",
        "-h" | "--help" | "help" => "help",
        "clean" | "autoremove" => "clean",
        _ => "unknown",
    }
}

fn main() {
    // Unix convention: die silently with SIGPIPE when the output pipe
    // closes (e.g. `pkx list | head`). Rust ignores SIGPIPE by default and
    // would panic on the broken pipe instead.
    unsafe {
        libc_signal(SIGPIPE, SIG_DFL);
    }

    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return;
    }
    let (cmd, rest) = (args[0].as_str(), &args[1..]);
    match classify(cmd) {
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
        _ => {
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
    use super::*;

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
}
