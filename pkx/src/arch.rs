//! Arch Linux's official repositories as a source of libraries Debian does
//! not have: which package has a file, and that package, verified.
//!
//! Trust: every package is signed by its Arch packager. Debian ships Arch's
//! keys (archlinux-keyring, checked by apt like any package); they verify
//! Arch's newest key package, and that one verifies everything else. A
//! package without a good signature is not used.

use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const MIRROR: &str = "https://geo.mirror.pkgbuild.com";
const REPOS: [&str; 2] = ["core", "extra"];
const DEBIAN_KEYS: &str = "/usr/share/keyrings/archlinux.gpg";

/// Files kept between runs: the package lists, the keys, packages.
pub fn cache_dir() -> PathBuf {
    std::env::var_os("ZYVON_LIB_CACHE").map_or_else(|| "/var/cache/zyvon/arch".into(), PathBuf::from)
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Pkg {
    pub name: String,
    pub base: String,
    pub version: String,
    pub repo: String,
    pub file: String,
    pub sha256: String,
    pub sig: String,
    pub arch: String,
    pub size: u64,
    pub depends: Vec<String>,
    /// Names of files directly in /usr/lib that are shared libraries.
    pub libs: Vec<String>,
    /// pkg-config modules, programs, CMake packages, GObject namespaces.
    pub pcs: Vec<String>,
    pub bins: Vec<String>,
    pub cmake: Vec<String>,
    pub girs: Vec<String>,
}

pub struct Arch {
    pub pkgs: Vec<Pkg>,
    names: HashMap<String, usize>,
    libs: HashMap<String, usize>,
}

/// Download `url` to `dest` (through a .part file, so a cut connection
/// never leaves half a file under the real name).
pub fn download(url: &str, dest: &Path, secs: u32) -> bool {
    let part = dest.with_extension("part");
    if let Some(d) = dest.parent() {
        let _ = fs::create_dir_all(d);
    }
    let ok = Command::new("curl")
        .args(["-fsSL", "--proto", "=https", "--retry", "2", "--connect-timeout", "20", "--max-time"])
        .arg(secs.to_string())
        .arg("-o")
        .arg(&part)
        .arg(url)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok && fs::rename(&part, dest).is_ok() {
        return true;
    }
    let _ = fs::remove_file(&part);
    false
}

pub fn sha256(path: &Path) -> Option<String> {
    let o = Command::new("sha256sum").arg(path).stderr(Stdio::null()).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    s.split_whitespace().next().map(|h| h.trim_start_matches('\\').to_string()).filter(|h| h.len() == 64)
}

fn age(path: &Path) -> Option<Duration> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(m).unwrap_or_default())
}

fn days(n: u64) -> Duration {
    Duration::from_secs(n * 24 * 3600)
}

/// Read a gzipped tar, calling `f(name, content)` for each file in it.
pub fn each_in_tar_gz(path: &Path, f: &mut dyn FnMut(&str, &[u8])) -> bool {
    let Ok(mut child) = Command::new("gzip").arg("-dc").arg(path).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
    else {
        return false;
    };
    let Some(out) = child.stdout.take() else { return false };
    let mut r = BufReader::with_capacity(1 << 20, out);
    let (mut head, mut body) = ([0u8; 512], Vec::new());
    let text = |b: &[u8]| {
        let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    let mut whole = false;
    loop {
        if r.read_exact(&mut head).is_err() {
            break;
        }
        if head[0] == 0 {
            whole = true;
            break;
        }
        let Ok(size) = u64::from_str_radix(text(&head[124..136]).trim(), 8) else { break };
        body.resize(size as usize, 0);
        let mut pad = [0u8; 512];
        let padding = (512 - (size % 512) as usize) % 512;
        if r.read_exact(&mut body).is_err() || r.read_exact(&mut pad[..padding]).is_err() {
            break;
        }
        if matches!(head[156], b'0' | 0) {
            let (name, prefix) = (text(&head[..100]), text(&head[345..500]));
            let name = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            f(&name, &body);
        }
    }
    // (gzip would block on a full pipe if the rest were left unread)
    let _ = std::io::copy(&mut r, &mut std::io::sink());
    child.wait().is_ok_and(|s| s.success()) && whole
}

/// One package's "desc" record: "%NAME%", its lines, an empty line, ….
fn parse_desc(desc: &str, repo: &str) -> Pkg {
    let mut p = Pkg { repo: repo.to_string(), ..Pkg::default() };
    let mut key = "";
    for l in desc.lines() {
        if l.is_empty() {
            key = "";
        } else if key.is_empty() {
            key = l;
        } else {
            match key {
                "%NAME%" => p.name = l.into(),
                "%BASE%" => p.base = l.into(),
                "%VERSION%" => p.version = l.into(),
                "%FILENAME%" => p.file = l.into(),
                "%SHA256SUM%" => p.sha256 = l.into(),
                "%PGPSIG%" => p.sig = l.into(),
                "%ARCH%" => p.arch = l.into(),
                "%CSIZE%" => p.size = l.parse().unwrap_or(0),
                "%DEPENDS%" => p.depends.push(l.into()),
                _ => {}
            }
        }
    }
    p
}

/// Sort one path of a package's file list into the record.
fn add_file(p: &mut Pkg, path: &str) {
    if let Some(rest) = path.strip_prefix("usr/lib/") {
        if !rest.contains('/') {
            if rest.contains(".so") {
                p.libs.push(rest.into());
            }
        } else if let Some(pc) = rest.strip_prefix("pkgconfig/").and_then(|x| x.strip_suffix(".pc")) {
            p.pcs.push(pc.into());
        } else if rest.starts_with("cmake/") {
            p.cmake.extend(cmake_name(rest));
        }
    } else if let Some(b) = path.strip_prefix("usr/bin/") {
        if !b.is_empty() && !b.contains('/') {
            p.bins.push(b.into());
        }
    } else if let Some(rest) = path.strip_prefix("usr/share/") {
        if let Some(pc) = rest.strip_prefix("pkgconfig/").and_then(|x| x.strip_suffix(".pc")) {
            p.pcs.push(pc.into());
        } else if let Some(g) = rest.strip_prefix("gir-1.0/").and_then(|x| x.strip_suffix(".gir")) {
            p.girs.push(g.into());
        } else if rest.contains("cmake/") {
            p.cmake.extend(cmake_name(rest));
        }
    }
}

/// "cmake/fmt/fmt-config.cmake" and ".../FmtConfig.cmake" are package "fmt" / "Fmt".
pub fn cmake_name(path: &str) -> Option<String> {
    let f = path.rsplit('/').next()?;
    let n = f.strip_suffix("Config.cmake").or_else(|| f.strip_suffix("-config.cmake"))?;
    (!n.is_empty()).then(|| n.to_string())
}

fn write_index(path: &Path, pkgs: &[Pkg]) -> bool {
    let part = path.with_extension("part");
    let mut s = String::new();
    for p in pkgs {
        let size = p.size.to_string();
        s += &["@", &p.name, &p.base, &p.version, &p.repo, &p.file, &p.sha256, &p.sig, &p.arch, &size].join("\t");
        s.push('\n');
        for (k, list) in
            [("d", &p.depends), ("l", &p.libs), ("c", &p.pcs), ("b", &p.bins), ("m", &p.cmake), ("g", &p.girs)]
        {
            if !list.is_empty() {
                s += k;
                for x in list {
                    s.push('\t');
                    s += x;
                }
                s.push('\n');
            }
        }
    }
    fs::write(&part, s).is_ok() && fs::rename(&part, path).is_ok()
}

fn read_index(text: &str) -> Vec<Pkg> {
    let mut pkgs: Vec<Pkg> = Vec::new();
    for l in text.lines() {
        let mut f = l.split('\t');
        let key = f.next().unwrap_or("");
        if key == "@" {
            let mut n = || f.next().unwrap_or("").to_string();
            pkgs.push(Pkg {
                name: n(),
                base: n(),
                version: n(),
                repo: n(),
                file: n(),
                sha256: n(),
                sig: n(),
                arch: n(),
                size: n().parse().unwrap_or(0),
                ..Pkg::default()
            });
        } else if let Some(p) = pkgs.last_mut() {
            let list = f.map(String::from).collect();
            match key {
                "d" => p.depends = list,
                "l" => p.libs = list,
                "c" => p.pcs = list,
                "b" => p.bins = list,
                "m" => p.cmake = list,
                "g" => p.girs = list,
                _ => {}
            }
        }
    }
    pkgs
}

impl Arch {
    /// The package lists; fetched when there are none, or they are older
    /// than two days (`fresh`: older than an hour: a package has already
    /// been replaced on the mirror).
    pub fn load(fresh: bool) -> Option<Arch> {
        let dir = cache_dir();
        let index = dir.join("index");
        let limit = if fresh { Duration::from_secs(3600) } else { days(2) };
        if age(&index).is_none_or(|a| a > limit) {
            eprintln!(":: fetching Arch's package lists (54 MB, at most every two days)");
            let mut pkgs = Vec::new();
            let mut ok = true;
            for repo in REPOS {
                let db = dir.join(format!("{repo}.files"));
                if !download(&format!("{MIRROR}/{repo}/os/x86_64/{repo}.files"), &db, 600) {
                    ok = false;
                    break;
                }
                let mut p = Pkg::default();
                ok &= each_in_tar_gz(&db, &mut |name, body| {
                    let text = String::from_utf8_lossy(body);
                    if name.ends_with("/desc") {
                        p = parse_desc(&text, repo);
                    } else if name.ends_with("/files") {
                        text.lines().for_each(|l| add_file(&mut p, l));
                        pkgs.push(std::mem::take(&mut p));
                    }
                });
            }
            if ok && !pkgs.is_empty() {
                let _ = write_index(&index, &pkgs);
                return Some(Arch::new(pkgs));
            }
            if !index.exists() {
                return None;
            }
            eprintln!("  [!] Arch's package lists could not be fetched: going on with the ones from before");
        }
        let pkgs = read_index(&fs::read_to_string(&index).ok()?);
        (!pkgs.is_empty()).then(|| Arch::new(pkgs))
    }

    pub fn new(pkgs: Vec<Pkg>) -> Arch {
        let names = pkgs.iter().enumerate().map(|(i, p)| (p.name.clone(), i)).collect();
        let mut libs: HashMap<String, usize> = HashMap::new();
        for (i, p) in pkgs.iter().enumerate() {
            for l in &p.libs {
                // The same library in two packages: the one it is named
                // after, i.e. the shorter name (gcc-libs, not gcc-libs-git).
                let e = libs.entry(l.clone()).or_insert(i);
                if p.name.len() < pkgs[*e].name.len() {
                    *e = i;
                }
            }
        }
        Arch { pkgs, names, libs }
    }

    pub fn by_name(&self, name: &str) -> Option<&Pkg> {
        self.names.get(name).map(|i| &self.pkgs[*i])
    }

    /// The package that has this library in /usr/lib.
    pub fn by_lib(&self, soname: &str) -> Option<&Pkg> {
        self.libs.get(soname).map(|i| &self.pkgs[*i])
    }

    /// The package file, downloaded and verified (kept for three days).
    pub fn fetch(&self, p: &Pkg) -> Option<PathBuf> {
        let dir = cache_dir().join("pkg");
        prune(&dir, days(3));
        fetch_verified(p, &dir, &keyring(self)?)
    }
}

/// Forget downloads older than `max`.
fn prune(dir: &Path, max: Duration) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if age(&e.path()).is_some_and(|a| a > max) {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn fetch_verified(p: &Pkg, dir: &Path, keys: &Keys) -> Option<PathBuf> {
    // (a name from the list is used in a path and an address)
    if p.file.is_empty() || p.file.contains('/') || p.file.starts_with('.') {
        return None;
    }
    let dest = dir.join(&p.file);
    if sha256(&dest).as_deref() != Some(&p.sha256) {
        let url = format!("{MIRROR}/{}/os/x86_64/{}", p.repo, p.file.replace('+', "%2B").replace(':', "%3A"));
        if !download(&url, &dest, 1800) {
            eprintln!("  [!] could not download {} from Arch", p.file);
            return None;
        }
        if sha256(&dest).as_deref() != Some(&p.sha256) {
            eprintln!("  [!] {} arrived damaged (checksum)", p.file);
            let _ = fs::remove_file(&dest);
            return None;
        }
    }
    if !keys.verify(&dest, &p.sig) {
        eprintln!("  [!] {}: Arch's signature could not be verified, not used", p.file);
        let _ = fs::remove_file(&dest);
        return None;
    }
    Some(dest)
}

struct Keys {
    ring: PathBuf,
    revoked: Vec<String>,
}

impl Keys {
    /// Is `sig` (base64, as in the package list) a good signature of `file`
    /// by a key of Arch that is not revoked?
    fn verify(&self, file: &Path, sig: &str) -> bool {
        let Some(raw) = base64(sig) else { return false };
        let sf = file.with_extension("sig");
        if fs::write(&sf, raw).is_err() {
            return false;
        }
        let out = Command::new("gpgv").args(["--status-fd", "1", "--keyring"]).arg(&self.ring).arg(&sf).arg(file).output();
        let _ = fs::remove_file(&sf);
        let Ok(o) = out else { return false };
        o.status.success() && signed_by(&String::from_utf8_lossy(&o.stdout)).is_some_and(|k| !self.revoked.contains(&k))
    }
}

/// The primary key's fingerprint in gpgv's status lines.
fn signed_by(status: &str) -> Option<String> {
    let l = status.lines().find_map(|l| l.strip_prefix("[GNUPG:] VALIDSIG "))?;
    l.split_whitespace().last().map(String::from)
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=' && !c.is_ascii_whitespace()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// gpgv reads binary keyrings only; Debian's copy is the text form.
fn dearmor(src: &Path, dest: &Path) -> bool {
    let Ok(text) = fs::read(src) else { return false };
    if !text.starts_with(b"-----BEGIN") {
        return fs::write(dest, text).is_ok();
    }
    let home = std::env::temp_dir().join(format!("pkx-gpg-{}", std::process::id()));
    let _ = fs::create_dir_all(&home);
    let out = Command::new("gpg")
        .arg("--homedir")
        .arg(&home)
        .arg("--dearmor")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut c| {
            if let Some(mut i) = c.stdin.take() {
                std::thread::spawn(move || {
                    let _ = i.write_all(&text);
                });
            }
            c.wait_with_output()
        });
    let _ = fs::remove_dir_all(&home);
    out.is_ok_and(|o| o.status.success() && !o.stdout.is_empty() && fs::write(dest, o.stdout).is_ok())
}

/// Arch's current keys, verified with the ones Debian ships (renewed every
/// month, and when a signature is by somebody new).
fn keyring(arch: &Arch) -> Option<Keys> {
    let dir = cache_dir();
    let (ring, revoked) = (dir.join("keys.gpg"), dir.join("keys.revoked"));
    let list = |p: &Path| fs::read_to_string(p).unwrap_or_default().split_whitespace().map(String::from).collect();
    if age(&ring).is_some_and(|a| a < days(30)) {
        return Some(Keys { ring, revoked: list(&revoked) });
    }
    if !Path::new(DEBIAN_KEYS).exists() && !crate::apt_quiet(&["install", "archlinux-keyring", "gpgv"]) {
        eprintln!("  [!] Arch's signing keys (Debian package archlinux-keyring) could not be installed");
        return None;
    }
    let _ = fs::create_dir_all(&dir);
    let first = dir.join("keys.debian");
    if !dearmor(Path::new(DEBIAN_KEYS), &first) {
        eprintln!("  [!] Arch's signing keys could not be read (gpg)");
        return None;
    }
    let debian = Keys { ring: first, revoked: list(&Path::new(DEBIAN_KEYS).with_file_name("archlinux-revoked")) };
    let newest = arch.by_name("archlinux-keyring").and_then(|p| fetch_verified(p, &dir.join("pkg"), &debian));
    let member = |f: &str| {
        let a = newest.as_ref()?;
        let o = Command::new("bsdtar").arg("-xOf").arg(a).arg(format!("usr/share/pacman/keyrings/{f}")).output().ok()?;
        (o.status.success() && !o.stdout.is_empty()).then_some(o.stdout)
    };
    match (member("archlinux.gpg"), member("archlinux-revoked")) {
        (Some(k), r) => {
            let raw = dir.join("keys.new");
            fs::write(&raw, k).ok()?;
            fs::write(&revoked, r.unwrap_or_default()).ok()?;
            let ok = dearmor(&raw, &ring);
            let _ = fs::remove_file(&raw);
            ok.then(|| Keys { ring, revoked: list(&revoked) })
        }
        // Without the newest keys Debian's copy still knows most packagers.
        _ => Some(debian),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESC: &str = "%FILENAME%\nopenssl-4.1.1-1-x86_64.pkg.tar.zst\n\n%NAME%\nopenssl\n\n%BASE%\nopenssl\n\n%VERSION%\n4.1.1-1\n\n%CSIZE%\n5928550\n\n%SHA256SUM%\nbcac\n\n%PGPSIG%\niHUE\n\n%ARCH%\nx86_64\n\n%DEPENDS%\nglibc\nzlib\n\n";

    #[test]
    fn package_records() {
        let mut p = parse_desc(DESC, "core");
        for f in [
            "usr/", "usr/bin/openssl", "usr/lib/libssl.so.4", "usr/lib/libssl.so", "usr/lib/ossl-modules/legacy.so",
            "usr/lib/pkgconfig/libssl.pc", "usr/share/pkgconfig/x.pc", "usr/lib/cmake/OpenSSL/OpenSSLConfig.cmake",
            "usr/lib/cmake/fmt/fmt-config.cmake", "usr/share/gir-1.0/Foo-1.0.gir", "usr/share/ECM/cmake/ECMConfig.cmake",
        ] {
            add_file(&mut p, f);
        }
        assert_eq!((p.name.as_str(), p.version.as_str(), p.size), ("openssl", "4.1.1-1", 5928550));
        assert_eq!(p.depends, ["glibc", "zlib"]);
        assert_eq!(p.libs, ["libssl.so.4", "libssl.so"]);
        assert_eq!(p.pcs, ["libssl", "x"]);
        assert_eq!(p.cmake, ["OpenSSL", "fmt", "ECM"]);
        assert_eq!((p.bins.clone(), p.girs.clone()), (vec!["openssl".to_string()], vec!["Foo-1.0".to_string()]));
        // what is written to the index is what comes back
        let f = std::env::temp_dir().join(format!("pkx-index-{}", std::process::id()));
        assert!(write_index(&f, &[p.clone(), Pkg { name: "b".into(), ..Pkg::default() }]));
        let back = read_index(&fs::read_to_string(&f).unwrap());
        let _ = fs::remove_file(&f);
        assert_eq!(back[0], p);
        assert_eq!(back.len(), 2);
    }

    #[test]
    fn the_library_is_in_the_package_named_after_it() {
        let mk = |n: &str, l: &str| Pkg { name: n.into(), libs: vec![l.into()], ..Pkg::default() };
        let a = Arch::new(vec![mk("foo-compat", "libfoo.so.1"), mk("foo", "libfoo.so.1"), mk("bar", "libbar.so.2")]);
        assert_eq!(a.by_lib("libfoo.so.1").unwrap().name, "foo");
        assert_eq!(a.by_name("bar").unwrap().libs, ["libbar.so.2"]);
        assert!(a.by_lib("libbaz.so").is_none());
    }

    #[test]
    fn signatures_and_base64() {
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("aGVsbG8h").unwrap(), b"hello!");
        assert!(base64("a*b").is_none() && base64("").is_none());
        let s = "[GNUPG:] NEWSIG\n[GNUPG:] VALIDSIG AAA 2026-12-01 1 0 4 0 22 10 00 BBB\n";
        assert_eq!(signed_by(s).as_deref(), Some("BBB"));
        assert!(signed_by("[GNUPG:] ERRSIG x").is_none());
    }

    #[test]
    fn reads_a_tar() {
        let d = std::env::temp_dir().join(format!("pkx-tar-{}", std::process::id()));
        let _ = fs::create_dir_all(d.join("p-1"));
        fs::write(d.join("p-1/desc"), "x".repeat(700)).unwrap();
        fs::write(d.join("p-1/files"), "").unwrap();
        let t = d.join("t.gz");
        let ok = Command::new("tar").arg("-czf").arg(&t).arg("-C").arg(&d).args(["p-1/desc", "p-1/files"]).status();
        assert!(ok.unwrap().success());
        let mut seen = Vec::new();
        assert!(each_in_tar_gz(&t, &mut |n, b| seen.push((n.to_string(), b.len()))));
        assert_eq!(seen, [("p-1/desc".to_string(), 700), ("p-1/files".to_string(), 0)]);
        // cut short: said so
        let b = fs::read(&t).unwrap();
        fs::write(&t, &b[..b.len() / 2]).unwrap();
        assert!(!each_in_tar_gz(&t, &mut |_, _| {}));
        let _ = fs::remove_dir_all(&d);
    }
}
