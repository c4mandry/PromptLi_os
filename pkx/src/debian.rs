//! Libraries on this system, in Debian 13, and in older Debian and Ubuntu
//! releases. Library packages of different releases live side by side by
//! design (libicu72 and libicu76), so an old one can be added without
//! touching what is there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::arch::{download, sha256};

/// Debian's file index, as the pacman wrapper keeps it.
fn contents_file() -> PathBuf {
    std::env::var_os("ZYVON_CONTENTS").map_or_else(|| "/var/cache/zyvon/Contents-amd64.gz".into(), PathBuf::from)
}

fn old_dir() -> PathBuf {
    crate::arch::cache_dir().with_file_name("older")
}

/// The library a path is, when it lies where the loader looks.
/// (libblas3 and liblapack3 keep theirs in blas/ and lapack/: alternatives)
fn lib_name(path: &str) -> Option<&str> {
    let path = path.strip_prefix("./").unwrap_or(path);
    let path = if path.starts_with("lib/") { path } else { path.strip_prefix("usr/")? };
    let mut f = path.strip_prefix("lib/")?;
    f = f.strip_prefix("x86_64-linux-gnu/").unwrap_or(f);
    f = f.strip_prefix("blas/").or_else(|| f.strip_prefix("lapack/")).unwrap_or(f);
    (!f.contains('/') && f.contains(".so")).then_some(f)
}

/// Read a "Contents" index ("path   section/package,section/package").
fn each_content(path: &Path, f: &mut dyn FnMut(&str, &str)) -> bool {
    let Ok(mut c) = Command::new("gzip").arg("-dc").arg(path).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
    else {
        return false;
    };
    let Some(out) = c.stdout.take() else { return false };
    let mut r = BufReader::with_capacity(1 << 20, out);
    let mut line = Vec::new();
    while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        if let Ok(l) = std::str::from_utf8(&line)
            && let Some((p, pk)) = l.trim_end().rsplit_once(char::is_whitespace)
        {
            // (several packages: the plain one, not libavcodec-extra61)
            let name = |s: &'_ str| s.rsplit('/').next().unwrap_or(s).to_string();
            let pk = pk.split(',').map(name).min_by_key(String::len).unwrap_or_default();
            f(p.trim_end(), &pk);
        }
        line.clear();
    }
    c.wait().is_ok_and(|s| s.success())
}

#[derive(Default)]
pub struct Debian {
    installed: Option<HashMap<String, PathBuf>>,
    index: Option<HashMap<String, String>>,
}

impl Debian {
    /// Where the loader finds a library on this system.
    pub fn installed(&mut self, soname: &str) -> Option<PathBuf> {
        let map = self.installed.get_or_insert_with(|| {
            let o = Command::new("/sbin/ldconfig").arg("-p").output();
            let text = o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            parse_ldconfig(&text)
        });
        map.get(soname).cloned()
    }

    /// The Debian 13 package that has a library.
    pub fn package_of(&mut self, soname: &str) -> Option<String> {
        if self.index.is_none() {
            let file = contents_file();
            let mut map = HashMap::new();
            if contents_fetch(&file) {
                each_content(&file, &mut |p, pk| {
                    if let Some(l) = lib_name(p) {
                        map.entry(l.to_string()).or_insert_with(|| pk.to_string());
                    }
                });
            }
            self.index = Some(map);
        }
        self.index.as_ref()?.get(soname).cloned()
    }

    /// Install Debian packages that hold needed libraries (marked as
    /// dependencies: they go again when nothing needs them).
    pub fn install(&mut self, packages: &[String]) -> bool {
        if packages.is_empty() {
            return true;
        }
        let mut a = vec!["install"];
        a.extend(packages.iter().map(String::as_str));
        let new: Vec<String> = packages.iter().filter(|p| !deb_installed(p)).cloned().collect();
        let ok = harmless(&a) && crate::apt_quiet(&a);
        mark_auto(&new);
        self.installed = None;
        ok
    }

    /// Install a library from the newest older release that has it.
    pub fn install_older(&mut self, soname: &str) -> bool {
        for s in SUITES {
            let Some(pkg) = s.package_of(soname) else { continue };
            match older_plan(&[pkg.clone()]) {
                Ok(plan) if !plan.is_empty() => {
                    eprintln!(":: {soname} is in {} ({pkg}): added from there", s.label);
                    let ok = install_files(&plan);
                    self.installed = None;
                    return ok && self.installed(soname).is_some();
                }
                Ok(_) => {}
                Err(why) => eprintln!("  [!] {pkg} of {}: {why}", s.label),
            }
        }
        false
    }
}

/// "	libfoo.so.1 (libc6,x86-64) => /lib/x86_64-linux-gnu/libfoo.so.1"
fn parse_ldconfig(text: &str) -> HashMap<String, PathBuf> {
    let mut m = HashMap::new();
    for l in text.lines() {
        if let Some((left, path)) = l.split_once(" => ")
            && let Some((name, kind)) = left.trim().split_once(" (")
            && kind.contains("x86-64")
        {
            // (the first one is the one the loader takes)
            m.entry(name.to_string()).or_insert_with(|| PathBuf::from(path));
        }
    }
    m
}

/// The mirror this system uses, for its file index.
fn contents_fetch(file: &Path) -> bool {
    let old = fs::metadata(file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if old.is_some_and(|a| a.as_secs() < 14 * 24 * 3600) {
        return true;
    }
    eprintln!(":: fetching the Debian file index (once; 13 MB)");
    download("https://deb.debian.org/debian/dists/trixie/main/Contents-amd64.gz", file, 600) || file.exists()
}

pub fn deb_installed(p: &str) -> bool {
    let o = Command::new("dpkg-query").args(["-W", "-f=${Status}", p]).stderr(Stdio::null()).output();
    o.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).ends_with(" installed"))
}

fn mark_auto(packages: &[String]) {
    if !packages.is_empty() {
        let _ = Command::new("apt-mark").arg("auto").args(packages).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

// ── Older releases ──────────────────────────────────────────────────

pub struct Suite {
    name: &'static str,
    pub label: &'static str,
    url: &'static str,
    security: Option<(&'static str, &'static str)>,
    sections: &'static [&'static str],
    keys: &'static str,
    keys_package: &'static str,
}

const DEBIAN: &str = "https://deb.debian.org/debian";
const DEBIAN_SECURITY: &str = "https://security.debian.org/debian-security";
const UBUNTU: &str = "https://archive.ubuntu.com/ubuntu";
const DEBIAN_KEYS: &str = "/usr/share/keyrings/debian-archive-keyring.gpg";
const UBUNTU_KEYS: &str = "/usr/share/keyrings/ubuntu-archive-keyring.gpg";

const fn debian(name: &'static str, label: &'static str, security: Option<&'static str>) -> Suite {
    let security = match security {
        Some(s) => Some((DEBIAN_SECURITY, s)),
        None => None,
    };
    let url = if security.is_some() { DEBIAN } else { "https://archive.debian.org/debian" };
    Suite { name, label, url, security, sections: &["main"], keys: DEBIAN_KEYS, keys_package: "debian-archive-keyring" }
}

const fn ubuntu(name: &'static str, label: &'static str, updates: &'static str) -> Suite {
    Suite {
        name,
        label,
        url: UBUNTU,
        security: Some((UBUNTU, updates)),
        sections: &["main", "universe"],
        keys: UBUNTU_KEYS,
        keys_package: "ubuntu-keyring",
    }
}

/// Newest first; Debian's own before Ubuntu's (whose library packages have
/// other names now and then: libicu74, libjpeg-turbo8).
pub const SUITES: &[Suite] = &[
    debian("bookworm", "Debian 12", Some("bookworm-security")),
    debian("bullseye", "Debian 11", Some("bullseye-security")),
    debian("buster", "Debian 10", None),
    ubuntu("noble", "Ubuntu 24.04", "noble-updates"),
    ubuntu("jammy", "Ubuntu 22.04", "jammy-updates"),
    ubuntu("focal", "Ubuntu 20.04", "focal-updates"),
];

/// A package of an older release.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Old {
    pub name: String,
    pub version: String,
    pub depends: String,
    pub provides: String,
    pub url: String,
    pub sha256: String,
    /// The release it is from ("bullseye").
    pub suite: String,
}

impl Suite {
    /// The signed list of this suite's files: (name, checksum).
    fn release(&self, url: &str, suite: &str) -> Option<HashMap<String, String>> {
        let dir = old_dir();
        let (raw, plain) = (dir.join(format!("{suite}.InRelease")), dir.join(format!("{suite}.Release")));
        let fresh = |p: &Path| {
            fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() < 7 * 24 * 3600)
        };
        if !fresh(&plain) {
            if !Path::new(self.keys).exists() && !crate::apt_quiet(&["install", self.keys_package]) {
                return None;
            }
            if !download_old(&format!("{url}/dists/{suite}/InRelease"), &raw, 60) {
                return None;
            }
            let _ = fs::remove_file(&plain);
            // One good signature is enough: an old release is also signed
            // with keys that are not in use any more.
            let o = Command::new("gpgv")
                .args(["--status-fd", "1", "--keyring", self.keys, "--output"])
                .arg(&plain)
                .arg(&raw)
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if !String::from_utf8_lossy(&o.stdout).contains("[GNUPG:] VALIDSIG ") {
                eprintln!("  [!] {}: the signature of its package list is not good, not used", self.label);
                let _ = fs::remove_file(&plain);
                return None;
            }
        }
        Some(parse_release(&fs::read_to_string(&plain).ok()?))
    }

    /// One file of the suite, checked against the signed list.
    fn file(&self, url: &str, suite: &str, name: &str) -> Option<PathBuf> {
        let want = self.release(url, suite)?.get(name)?.clone();
        let dest = old_dir().join(format!("{suite}_{}", name.replace('/', "_")));
        if sha256(&dest).as_deref() == Some(&want) {
            return Some(dest);
        }
        let ok = download_old(&format!("{url}/dists/{suite}/{name}"), &dest, 900) && sha256(&dest).as_deref() == Some(&want);
        if !ok {
            let _ = fs::remove_file(&dest);
        }
        ok.then_some(dest)
    }

    /// The package of this release that has a library.
    fn package_of(&self, soname: &str) -> Option<String> {
        // Debian lists the files per section, Ubuntu for the whole suite.
        let name = if self.url == UBUNTU { "Contents-amd64.gz" } else { "main/Contents-amd64.gz" };
        let f = self.file(self.url, self.name, name)?;
        let mut hit = None;
        each_content(&f, &mut |p, pk| {
            if hit.is_none() && lib_name(p) == Some(soname) {
                hit = Some(pk.to_string());
            }
        });
        hit
    }

    /// Every package of this release by name, security updates included.
    fn packages(&self) -> HashMap<String, Old> {
        let mut m: HashMap<String, Old> = HashMap::new();
        let mut lists = vec![(self.url, self.name)];
        lists.extend(self.security);
        for (url, suite) in lists {
            for sec in self.sections {
                let Some(f) = self.file(url, suite, &format!("{sec}/binary-amd64/Packages.xz")) else { continue };
                let Ok(o) = Command::new("xz").arg("-dc").arg(&f).output() else { continue };
                for mut p in parse_packages(&String::from_utf8_lossy(&o.stdout), url) {
                    p.suite = self.name.into();
                    let e = m.entry(p.name.clone()).or_insert_with(|| p.clone());
                    if e.version != p.version && newer(&p.version, &e.version) {
                        *e = p;
                    }
                }
            }
        }
        m
    }
}

/// A file of an older release. Debian moves a release to its archive when
/// its support ends, the files first and the lists later (Debian 11 at the
/// end of 2026): then it is there. (Every file's checksum is checked.)
fn download_old(url: &str, dest: &Path, secs: u32) -> bool {
    let archived = [(DEBIAN_SECURITY, "https://archive.debian.org/debian-security"), (DEBIAN, "https://archive.debian.org/debian")]
        .iter()
        .find_map(|(from, to)| Some(format!("{to}{}", url.strip_prefix(from)?)));
    download(url, dest, secs) || archived.is_some_and(|u| download(&u, dest, secs))
}

fn newer(a: &str, b: &str) -> bool {
    compare(a, "gt", b)
}

fn compare(a: &str, op: &str, b: &str) -> bool {
    Command::new("dpkg").args(["--compare-versions", a, op, b]).status().is_ok_and(|s| s.success())
}

/// The SHA256 part of a Release file: name → checksum.
fn parse_release(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let mut on = false;
    for l in text.lines() {
        if !l.starts_with(' ') {
            on = l.starts_with("SHA256:");
        } else if on {
            let mut f = l.split_whitespace();
            if let (Some(h), Some(_), Some(n)) = (f.next(), f.next(), f.next()) {
                m.insert(n.to_string(), h.to_string());
            }
        }
    }
    m
}

fn parse_packages(text: &str, url: &str) -> Vec<Old> {
    let mut out = Vec::new();
    for st in text.split("\n\n") {
        let mut p = Old::default();
        let mut pre = String::new();
        for l in st.lines() {
            let Some((k, v)) = l.split_once(": ") else { continue };
            match k {
                "Package" => p.name = v.into(),
                "Version" => p.version = v.into(),
                "Depends" => p.depends = v.into(),
                "Pre-Depends" => pre = v.into(),
                "Provides" => p.provides = v.into(),
                "Filename" => p.url = format!("{url}/{v}"),
                "SHA256" => p.sha256 = v.into(),
                _ => {}
            }
        }
        if !pre.is_empty() {
            p.depends = if p.depends.is_empty() { pre } else { format!("{pre}, {}", p.depends) };
        }
        if !p.name.is_empty() && p.sha256.len() == 64 {
            out.push(p);
        }
    }
    out
}

/// One alternative of a dependency: "libfoo1 (>= 1.2)" → name, relation, version.
pub fn parse_dep(d: &str) -> (String, Option<(String, String)>) {
    let d = d.trim();
    let name = d.split([' ', '(', '[', '<']).next().unwrap_or("").split(':').next().unwrap_or("").to_string();
    let rel = d.split_once('(').and_then(|(_, r)| r.split_once(')')).map(|(r, _)| r.trim());
    let rel = rel.and_then(|r| {
        let i = r.find(|c: char| !"<>=".contains(c))?;
        Some((r[..i].to_string(), r[i..].trim().to_string()))
    });
    (name, rel)
}

/// Does version `have` fulfil "(>= 1.2)"?
fn fulfils(have: &str, rel: &Option<(String, String)>) -> bool {
    let Some((op, want)) = rel else { return true };
    let op = match op.as_str() {
        ">=" => "ge",
        "<=" => "le",
        ">>" => "gt",
        "<<" => "lt",
        _ => "eq",
    };
    compare(have, op, want)
}

/// Can apt fulfil this dependency ("a (>= 1) | b") from Debian 13?
fn apt_can(dep: &str) -> bool {
    Command::new("apt-get")
        .args(["-s", "-qq", "-o", "Debug::NoLocking=1", "satisfy", dep])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The dependencies in `list` that Debian 13 cannot fulfil.
pub fn unfulfilled(list: &str) -> Vec<String> {
    if list.trim().is_empty() || apt_can(list) {
        return Vec::new();
    }
    list.split(',').map(str::trim).filter(|d| !d.is_empty() && !apt_can(d)).map(String::from).collect()
}

/// The packages of older releases needed for `wanted` (dependencies that
/// Debian 13 cannot fulfil), with what they need themselves. Everything
/// that belongs together comes from one release.
pub fn older_plan(wanted: &[String]) -> Result<Vec<Old>, String> {
    let mut why = String::new();
    for s in SUITES {
        let all = s.packages();
        if all.is_empty() {
            continue;
        }
        match plan_from(wanted, &all, &|d| apt_can(d)) {
            Ok(p) => return Ok(p),
            Err(w) if why.is_empty() => why = w,
            Err(_) => {}
        }
    }
    Err(if why.is_empty() { "the older releases could not be read (no internet?)".into() } else { why })
}

fn plan_from(wanted: &[String], all: &HashMap<String, Old>, apt: &dyn Fn(&str) -> bool) -> Result<Vec<Old>, String> {
    let mut plan: BTreeMap<String, Old> = BTreeMap::new();
    let mut queue: Vec<String> = wanted.to_vec();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(dep) = queue.pop() {
        if !seen.insert(dep.clone()) {
            continue;
        }
        let alts: Vec<_> = dep.split('|').map(parse_dep).collect();
        if alts.iter().any(|(n, _)| plan.contains_key(n)) {
            continue;
        }
        let hit = alts.iter().find_map(|(n, r)| {
            let direct = all.get(n).filter(|p| fulfils(&p.version, r));
            direct.or_else(|| {
                let mut by: Vec<&Old> =
                    all.values().filter(|p| p.provides.split(',').any(|x| parse_dep(x).0 == *n)).collect();
                by.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
                by.first().copied()
            })
        });
        let Some(p) = hit else { return Err(format!("nothing older has {dep}")) };
        // Never an older C library, compiler runtime or init system in
        // place of the system's: only things that stand beside it.
        if is_base(&p.name) {
            return Err(format!("{} belongs to the base system", p.name));
        }
        plan.insert(p.name.clone(), p.clone());
        if plan.len() > 60 {
            return Err("it needs too many old packages".into());
        }
        if !p.depends.is_empty() && !apt(&p.depends) {
            queue.extend(p.depends.split(',').map(str::trim).filter(|d| !d.is_empty() && !apt(d)).map(String::from));
        }
    }
    Ok(plan.into_values().collect())
}

fn is_base(name: &str) -> bool {
    const BASE: [&str; 16] = [
        "libc6", "libc-bin", "libc6-dev", "libgcc-s1", "gcc-12-base", "libstdc++6", "systemd", "libsystemd0",
        "libudev1", "udev", "dpkg", "apt", "bash", "coreutils", "util-linux", "base-files",
    ];
    BASE.contains(&name) || name.starts_with("linux-image") || name.starts_with("python3-minimal")
}

/// Download packages of older releases. None when one does not arrive.
pub fn fetch_old(plan: &[Old]) -> Option<Vec<PathBuf>> {
    let dir = old_dir().join("pkg");
    plan.iter()
        .map(|p| {
            let dest = dir.join(p.url.rsplit('/').next()?);
            if sha256(&dest).as_deref() == Some(&p.sha256) {
                return Some(dest);
            }
            let ok = download_old(&p.url, &dest, 900) && sha256(&dest).as_deref() == Some(&p.sha256);
            if !ok {
                eprintln!("  [!] could not download {} {}", p.name, p.version);
                let _ = fs::remove_file(&dest);
            }
            ok.then_some(dest)
        })
        .collect()
}

/// Install packages of older releases as dependencies, if that removes and
/// downgrades nothing.
pub fn install_files(plan: &[Old]) -> bool {
    let Some(files) = fetch_old(plan) else { return false };
    let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    let mut a = vec!["install"];
    a.extend(files.iter().map(String::as_str));
    if !harmless(&a) || !crate::apt_quiet(&a) {
        return false;
    }
    mark_auto(&plan.iter().map(|p| p.name.clone()).collect::<Vec<_>>());
    remember(plan);
    true
}

/// Would apt only add packages?
pub fn harmless(args: &[&str]) -> bool {
    let o = Command::new("apt-get").args(["-s", "-qq", "-y", "-o", "Debug::NoLocking=1"]).args(args).output();
    let Ok(o) = o else { return false };
    let text = String::from_utf8_lossy(&o.stdout);
    let gone: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("Remv ")).collect();
    if !gone.is_empty() {
        eprintln!("  [!] this would remove {}: not done", gone.join(", "));
    }
    o.status.success() && gone.is_empty()
}

/// Which packages came from an older release (`pkx -Syu` looks for their
/// security updates there).
const OLD_LIST: &str = "/var/lib/zyvon/older-pkgs";
fn remember(plan: &[Old]) {
    let mut all = read_old_list(&fs::read_to_string(OLD_LIST).unwrap_or_default());
    all.extend(plan.iter().map(|p| (p.name.clone(), p.suite.clone())));
    write_old_list(&all);
}

/// "libssl1.1 bullseye" a line.
fn read_old_list(text: &str) -> BTreeMap<String, String> {
    text.lines().filter_map(|l| l.split_once(' ')).map(|(n, s)| (n.to_string(), s.trim().to_string())).collect()
}

fn write_old_list(all: &BTreeMap<String, String>) {
    let _ = fs::create_dir_all("/var/lib/zyvon");
    let text: String = all.iter().map(|(n, s)| format!("{n} {s}\n")).collect();
    let _ = fs::write(OLD_LIST, text);
}

fn installed_version(p: &str) -> Option<String> {
    let o = Command::new("dpkg-query").args(["-W", "-f=${Status}|${Version}", p]).stderr(Stdio::null()).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout).into_owned();
    t.split_once(" installed|").map(|(_, v)| v.to_string())
}

/// Security updates for what came from older releases (apt does not know
/// them). Each from its own release only.
pub fn update_older() {
    let mut all = read_old_list(&fs::read_to_string(OLD_LIST).unwrap_or_default());
    if all.is_empty() {
        return;
    }
    let before = all.len();
    let have: HashMap<String, String> = all.keys().filter_map(|p| Some((p.clone(), installed_version(p)?))).collect();
    all.retain(|p, _| have.contains_key(p));
    if all.len() != before {
        write_old_list(&all);
    }
    for s in SUITES.iter().filter(|s| all.values().any(|v| v == s.name)) {
        let offered = s.packages();
        let new: Vec<Old> = outdated(&all, s.name, &have, &offered, &newer);
        if !new.is_empty() {
            let names: Vec<String> = new.iter().map(|p| format!("{} {}", p.name, p.version)).collect();
            println!("[pkx] updates from {}: {}", s.label, names.join(", "));
            if !install_files(&new) {
                eprintln!("  [!] they could not be installed");
            }
        }
    }
}

fn outdated(
    all: &BTreeMap<String, String>,
    suite: &str,
    have: &HashMap<String, String>,
    offered: &HashMap<String, Old>,
    newer: &dyn Fn(&str, &str) -> bool,
) -> Vec<Old> {
    let mine = all.iter().filter(|(_, s)| *s == suite).filter_map(|(n, _)| Some((offered.get(n)?, have.get(n)?)));
    mine.filter(|(o, h)| newer(&o.version, h)).map(|(o, _)| o.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_paths() {
        assert_eq!(lib_name("usr/lib/x86_64-linux-gnu/libfoo.so.1"), Some("libfoo.so.1"));
        assert_eq!(lib_name("lib/x86_64-linux-gnu/libc.so.6"), Some("libc.so.6"));
        assert_eq!(lib_name("./usr/lib/libbar.so"), Some("libbar.so"));
        assert_eq!(lib_name("usr/lib/x86_64-linux-gnu/blas/libblas.so.3"), Some("libblas.so.3"));
        assert_eq!(lib_name("usr/lib/x86_64-linux-gnu/gtk-3.0/x.so"), None);
        assert_eq!(lib_name("usr/share/doc/libfoo"), None);
    }

    #[test]
    fn ldconfig_lines() {
        let m = parse_ldconfig(
            "2 libs found in cache\n\tlibz.so.1 (libc6,x86-64) => /lib/x86_64-linux-gnu/libz.so.1\n\tlibz.so.1 (libc6) => /lib/i386-linux-gnu/libz.so.1\n\tlibz.so.1 (libc6,x86-64) => /usr/lib/libz.so.1\n",
        );
        assert_eq!(m["libz.so.1"], PathBuf::from("/lib/x86_64-linux-gnu/libz.so.1"));
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn dependencies_and_lists() {
        assert_eq!(parse_dep(" libfoo1:any (>= 1:2.3~rc1) "), ("libfoo1".into(), Some((">=".into(), "1:2.3~rc1".into()))));
        assert_eq!(parse_dep("bar"), ("bar".into(), None));
        let r = parse_release("Origin: Debian\nMD5Sum:\n aa 1 main/x\nSHA256:\n bb 2 main/x\n cc 3 main/y\nEnd: 1\n dd 4 z\n");
        assert_eq!((r["main/x"].as_str(), r["main/y"].as_str(), r.len()), ("bb", "cc", 2));
        let sum = "a".repeat(64);
        let text = format!(
            "Package: libssl1.1\nVersion: 1.1.1w-0\nPre-Depends: base\nDepends: libc6 (>= 2.25), debconf\nFilename: pool/x.deb\nSHA256: {sum}\n\nPackage: broken\n"
        );
        let p = parse_packages(&text, "https://m");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].depends, "base, libc6 (>= 2.25), debconf");
        assert_eq!(p[0].url, "https://m/pool/x.deb");
    }

    #[test]
    fn updates_come_from_the_same_release() {
        let all = read_old_list("libicu72 bookworm\nlibssl1.1 bullseye\nbroken\n");
        assert_eq!(all.len(), 2);
        let have: HashMap<_, _> = [("libssl1.1".to_string(), "1".to_string()), ("libicu72".into(), "1".into())].into();
        let old = |n: &str, v: &str| (n.to_string(), Old { name: n.into(), version: v.into(), ..Old::default() });
        let offered: HashMap<_, _> = [old("libssl1.1", "2"), old("libicu72", "2"), old("other", "3")].into();
        let up = outdated(&all, "bullseye", &have, &offered, &|a, b| a > b);
        assert_eq!(up.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["libssl1.1"]);
        assert!(outdated(&all, "bullseye", &have, &[old("libssl1.1", "1")].into(), &|a, b| a > b).is_empty());
    }

    #[test]
    fn plans_bring_what_debian_13_lacks_and_nothing_else() {
        let old = |n: &str, d: &str| (n.to_string(), Old { name: n.into(), version: "1.0".into(), depends: d.into(), ..Old::default() });
        let all: HashMap<_, _> = [
            old("libwebkit", "libc6 (>= 2.3), libjsc (= 1.0), libicu72 (>= 0.5), libz | libgone"),
            old("libjsc", "libicu72"),
            old("libicu72", "libc6"),
            old("needs-libc", "libc6 (>= 0.99)"),
            old("libc6", ""),
        ]
        .into();
        // Debian 13 has libc6 and libz only
        let apt = |d: &str| d.split(',').all(|c| c.split('|').any(|a| matches!(parse_dep(a).0.as_str(), "libc6" | "libz") && !a.contains(">= 0.99")));
        let names = |w: &str| plan_from(&[w.to_string()], &all, &apt).map(|p| p.into_iter().map(|x| x.name).collect::<Vec<_>>());
        assert_eq!(names("libwebkit").unwrap(), ["libicu72", "libjsc", "libwebkit"]);
        assert!(names("nowhere").unwrap_err().contains("nowhere"));
        // an old C library is never brought in
        assert!(names("needs-libc").unwrap_err().contains("base system"));
    }
}
