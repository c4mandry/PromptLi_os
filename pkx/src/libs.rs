//! `pkx lib …`: what to do about a library Debian 13 does not have. The
//! pacman wrapper calls it while it installs AUR and Arch packages.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio, exit};

use crate::arch::{Arch, Pkg};
use crate::bundle::{self, GLIBC, Report, Source};
use crate::debian::Debian;

/// The real sources: this system, Debian 13, Arch, older releases.
struct System {
    debian: Debian,
    arch: Option<Arch>,
    asked_arch: bool,
    /// Arch packages unpacked here, removed at the end.
    tmp: PathBuf,
    unpacked: HashMap<String, Option<PathBuf>>,
    /// What the package says it depends on (Arch names).
    depends: Vec<String>,
}

impl System {
    fn new(depends: Vec<String>) -> Option<System> {
        let tmp = PathBuf::from(format!("/var/tmp/zyvon-lib-{}", std::process::id()));
        fs::create_dir_all(&tmp).ok()?;
        Some(System {
            debian: Debian::default(),
            arch: None,
            asked_arch: false,
            tmp,
            unpacked: HashMap::new(),
            depends,
        })
    }

    fn arch_lists(&mut self) -> Option<&Arch> {
        if !self.asked_arch {
            self.asked_arch = true;
            let tools = [("patchelf", "patchelf"), ("bsdtar", "libarchive-tools"), ("gpgv", "gpgv"), ("curl", "curl")];
            let missing: Vec<&str> = tools.iter().filter(|(b, _)| !crate::find_in_path(b)).map(|(_, p)| *p).collect();
            let mut a = vec!["install"];
            a.extend(&missing);
            if missing.is_empty() || crate::apt_quiet(&a) {
                self.arch = Arch::load(false);
            }
        }
        self.arch.as_ref()
    }

    /// An Arch package, downloaded and verified.
    fn fetch(&mut self, p: &Pkg) -> Option<PathBuf> {
        if let Some(f) = self.arch.as_ref()?.fetch(p) {
            return Some(f);
        }
        // Replaced on the mirror since the lists were fetched?
        let new = Arch::load(true)?;
        let now = new.by_name(&p.name).cloned();
        let file = now.filter(|n| n.file != p.file).and_then(|n| new.fetch(&n));
        self.arch = Some(new);
        file
    }

    /// Its /usr/lib (and Qt's data), unpacked.
    fn unpack(&mut self, p: &Pkg) -> Option<PathBuf> {
        if let Some(d) = self.unpacked.get(&p.name) {
            return d.clone();
        }
        let file = self.fetch(p);
        let dir = self.tmp.join(&p.name);
        let done = file.is_some_and(|f| {
            // (of the C library only the libraries: its locales are 15 MB)
            let want = if p.name == "glibc" { "usr/lib/l*.so*" } else { "usr/lib" };
            let _ = fs::create_dir_all(&dir);
            Command::new("bsdtar")
                .args(["-xf"])
                .arg(&f)
                .arg("-C")
                .arg(&dir)
                .args(["--include", want])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        });
        let dir = done.then_some(dir);
        self.unpacked.insert(p.name.clone(), dir.clone());
        dir
    }
}

impl Drop for System {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.tmp);
    }
}

impl Source for System {
    fn system(&mut self, sonames: &[String]) -> HashMap<String, PathBuf> {
        let lacking: Vec<&String> = sonames.iter().filter(|s| self.debian.installed(s).is_none()).collect();
        let packages: BTreeSet<String> = lacking.iter().filter_map(|s| self.debian.package_of(s)).collect();
        if !packages.is_empty() {
            let packages: Vec<String> = packages.into_iter().collect();
            eprintln!(":: installing libraries from Debian: {}", packages.join(" "));
            if !self.debian.install(&packages) {
                for p in packages {
                    self.debian.install(&[p]);
                }
            }
        }
        sonames.iter().filter_map(|s| Some((s.clone(), self.debian.installed(s)?))).collect()
    }

    fn arch(&mut self, soname: &str) -> Option<(PathBuf, String)> {
        let lists = self.arch_lists()?;
        let p = if GLIBC.contains(&soname) { lists.by_name("glibc") } else { lists.by_lib(soname) };
        if let Some(p) = p.cloned() {
            let dir = self.unpack(&p)?;
            let f = bundle::follow(&dir, &dir.join("usr/lib").join(soname))?;
            return Some((f, format!("{} {}", p.name, p.version)));
        }
        // A private part of a package that is here already (libpulse's
        // libpulsecommon, in a directory of its own).
        for (name, dir) in &self.unpacked {
            let Some(dir) = dir else { continue };
            let mut all = Vec::new();
            bundle::files(&dir.join("usr/lib"), &mut all);
            if let Some(f) = all.into_iter().find(|f| f.file_name().is_some_and(|n| n == soname)) {
                let version = self.arch.as_ref().and_then(|a| a.by_name(name)).map_or("", |p| p.version.as_str());
                return Some((f, format!("{name} {version}")));
            }
        }
        None
    }

    fn older(&mut self, soname: &str) -> bool {
        self.debian.install_older(soname)
    }

    fn extras(&mut self, sonames: &[String]) -> Vec<(PathBuf, String)> {
        let has = |s: &str| sonames.iter().any(|x| x == s);
        let mut out = Vec::new();
        // Qt from Arch looks for its plugins and QML modules next to itself.
        for (core, qml, prefix, dir) in [
            ("libQt6Core.so.6", "libQt6Qml.so.6", "qt6-", "qt6"),
            ("libQt5Core.so.5", "libQt5Qml.so.5", "qt5-", "qt"),
        ] {
            if !has(core) {
                continue;
            }
            let mut names: BTreeSet<String> =
                ["base", "svg", "wayland"].iter().map(|n| format!("{prefix}{n}")).collect();
            if has(qml) {
                names.insert(format!("{prefix}declarative"));
            }
            names.extend(self.depends.iter().filter(|d| d.starts_with(prefix)).cloned());
            for n in names {
                let Some(p) = self.arch.as_ref().and_then(|a| a.by_name(&n)).cloned() else { continue };
                let Some(root) = self.unpack(&p) else { continue };
                for part in ["plugins", "qml"] {
                    if part == "qml" && !has(qml) {
                        continue;
                    }
                    let base = root.join("usr/lib").join(dir).join(part);
                    let mut all = Vec::new();
                    bundle::files(&base, &mut all);
                    for f in all {
                        let Ok(rel) = f.strip_prefix(&base).map(Path::to_path_buf) else { continue };
                        let rel = rel.display().to_string();
                        // (not for running programs, or for databases)
                        if ["designer/", "qmltooling/", "qmllint/", "qmlls/", "sqldrivers/"].iter().any(|x| rel.starts_with(x))
                            && !rel.ends_with("libqsqlite.so")
                        {
                            continue;
                        }
                        out.push((f, format!("lib/{dir}/{part}/{rel}")));
                    }
                }
            }
        }
        out
    }
}

/// `pkx lib bundle <unpacked package> <name> [dependency…]`: see bundle.rs.
/// Prints "missing <library> <file>" for what was found nowhere, or
/// "refused <reason>" (and fails) when the package cannot work here.
fn cmd_bundle(args: &[String]) -> i32 {
    let [root, name, depends @ ..] = args else {
        eprintln!("usage: pkx lib bundle <directory> <name> [dependency…]");
        return 2;
    };
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        eprintln!("pkx: bad package name '{name}'");
        return 2;
    }
    let depends = depends.iter().map(|d| d.split(['<', '>', '=']).next().unwrap_or(d).to_string()).collect();
    let Some(mut src) = System::new(depends) else {
        eprintln!("pkx: cannot write to /var/tmp");
        return 1;
    };
    match bundle::bundle(Path::new(root), name, &mut src) {
        Ok(r) => {
            for (lib, file) in &r.missing {
                println!("missing {lib} {}", file.display());
            }
            if let Some(t) = summary(name, &r) {
                eprintln!("{t}");
            }
            0
        }
        Err(why) => {
            println!("refused {why}");
            1
        }
    }
}

/// The same for a .deb unpacked in `root`. False: something was found nowhere.
pub fn bundle_dir(root: &Path, name: &str) -> Result<bool, String> {
    let mut src = System::new(Vec::new()).ok_or("cannot write to /var/tmp")?;
    let r = bundle::bundle(root, name, &mut src)?;
    if let Some(t) = summary(name, &r) {
        eprintln!("{t}");
    }
    Ok(r.missing.is_empty())
}

/// `pkx lib arch-info <name>`: Arch's official package of that name, one
/// "key value" a line. Fails when Arch has none.
fn cmd_arch_info(args: &[String]) -> i32 {
    let Some(mut src) = System::new(Vec::new()) else { return 1 };
    let Some(p) = args.first().and_then(|n| src.arch_lists()?.by_name(n)) else { return 1 };
    println!("base {}\nversion {}\narch {}\nprograms {}\nlibraries {}", p.base, p.version, p.arch, p.bins.len(), p.libs.len());
    println!("megabytes {}", p.size / 1_000_000 + 1);
    for d in &p.depends {
        println!("depend {d}");
    }
    0
}

/// `pkx lib arch-get <name>`: download and verify it, print the file.
fn cmd_arch_get(args: &[String]) -> i32 {
    let Some(mut src) = System::new(Vec::new()) else { return 1 };
    let Some(p) = args.first().and_then(|n| src.arch_lists()?.by_name(n)).cloned() else { return 1 };
    match src.fetch(&p) {
        Some(f) => {
            println!("{}", f.display());
            0
        }
        None => 1,
    }
}

fn summary(name: &str, r: &Report) -> Option<String> {
    let libs: Vec<&str> = r.added.keys().map(String::as_str).filter(|l| !GLIBC.contains(l)).collect();
    if r.added.is_empty() {
        return None;
    }
    let mb = r.bytes / 1_000_000 + 1;
    let what = match libs.len() {
        0 => "Arch's C library".to_string(),
        n if n > 6 => format!("{}, … ({n} libraries)", libs[..5].join(", ")),
        _ => libs.join(", "),
    };
    let also = if r.glibc && !libs.is_empty() { " and Arch's C library" } else { "" };
    Some(format!(":: {name} needs {what}{also}, newer than Debian 13's: added from Arch for this program only ({mb} MB)"))
}

pub fn cmd(args: &[String]) -> ! {
    let code = match args.first().map(String::as_str) {
        Some("bundle") => cmd_bundle(&args[1..]),
        Some("arch-info") => cmd_arch_info(&args[1..]),
        Some("arch-get") => cmd_arch_get(&args[1..]),
        _ => {
            eprintln!("pkx lib: for zyvon's own tools (bundle, arch-info, arch-get)");
            2
        }
    };
    exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_was_added() {
        let mut r = Report { bytes: 9_100_000, ..Report::default() };
        assert!(summary("x", &r).is_none());
        r.added.insert("libssl.so.4".into(), "openssl 4.1.1-1".into());
        assert_eq!(
            summary("paru-bin", &r).unwrap(),
            ":: paru-bin needs libssl.so.4, newer than Debian 13's: added from Arch for this program only (10 MB)"
        );
        r.added.insert("libc.so.6".into(), "glibc 2.44-1".into());
        r.glibc = true;
        assert!(summary("x", &r).unwrap().contains("libssl.so.4 and Arch's C library, newer"));
        for i in 0..8 {
            r.added.insert(format!("lib{i}.so.1"), "p 1".into());
        }
        assert!(summary("x", &r).unwrap().contains("… (9 libraries)"));
    }
}
