//! Make a ready-made program start on Debian 13 when it was built for a
//! newer system: the libraries it needs that Debian does not have (or has
//! too old) are put next to it, in /usr/lib/zyvon-libs/<package>/lib, and
//! only this program looks there. Nothing of the system is replaced, and
//! removing the package removes them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use crate::elf::{self, Elf};

const BASE: &str = "usr/lib/zyvon-libs";
const LOADER: &str = "ld-linux-x86-64.so.2";
const SYSTEM_LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

/// The parts of the C library: they only work together, from one version.
pub const GLIBC: [&str; 13] = [
    "libc.so.6", "libm.so.6", "libmvec.so.1", "libpthread.so.0", "libdl.so.2", "librt.so.1", "libresolv.so.2",
    "libutil.so.1", "libanl.so.1", "libBrokenLocale.so.1", "libnss_compat.so.2", "libnss_hesiod.so.2", LOADER,
];

/// Libraries that use each other's private parts: all of them from one
/// place, or none.
const FAMILIES: [&str; 2] = ["libQt6", "libQt5"];

/// Where libraries come from (the tests bring their own).
pub trait Source {
    /// The library as this system has it, or gets it from Debian 13.
    fn system(&mut self, sonames: &[String]) -> HashMap<String, PathBuf>;
    /// Arch's file of it, and "package version".
    fn arch(&mut self, soname: &str) -> Option<(PathBuf, String)>;
    /// Install it from an older release; `system` finds it afterwards.
    fn older(&mut self, soname: &str) -> bool;
    /// Files that these libraries load by themselves (Qt's plugins): where
    /// they are now, and their place below the bundle.
    fn extras(&mut self, sonames: &[String]) -> Vec<(PathBuf, String)>;
}

#[derive(Debug, Default)]
pub struct Report {
    /// Library → "package version" it came from.
    pub added: BTreeMap<String, String>,
    pub bytes: u64,
    pub glibc: bool,
    /// (library, file that needs it): found nowhere.
    pub missing: Vec<(String, PathBuf)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Part of the package.
    Own,
    /// A library added for it.
    Added,
    /// Something an added library loads when it finds it (a Qt plugin).
    Extra,
}

struct Obj {
    /// Where it is now.
    path: PathBuf,
    elf: Rc<Elf>,
    kind: Kind,
}

/// "/usr/lib/libfoo.so" (built in as a path) → "libfoo.so"
fn plain(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Every regular file below `dir`, links not followed.
pub fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if e.file_name() != "DEBIAN" {
                files(&e.path(), out);
            }
        } else if t.is_file() {
            out.push(e.path());
        }
    }
}

/// Names a library of the package can be asked for: its own, those of the
/// links to it.
fn library_names(root: &Path) -> HashMap<String, PathBuf> {
    fn walk(root: &Path, dir: &Path, m: &mut HashMap<String, PathBuf>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let (p, Ok(t)) = (e.path(), e.file_type()) else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if t.is_dir() {
                walk(root, &p, m);
            } else if name.contains(".so") {
                let real = if t.is_symlink() { follow(root, &p) } else { Some(p) };
                if let Some(r) = real {
                    m.entry(name).or_insert(r);
                }
            }
        }
    }
    let mut m = HashMap::new();
    walk(root, root, &mut m);
    m
}

/// Follow a link inside the package (absolute targets are below `root`).
pub fn follow(root: &Path, link: &Path) -> Option<PathBuf> {
    let mut p = link.to_path_buf();
    for _ in 0..8 {
        let t = match fs::read_link(&p) {
            Ok(t) => t,
            Err(_) => return p.is_file().then_some(p),
        };
        p = if t.is_absolute() { root.join(t.strip_prefix("/").ok()?) } else { p.parent()?.join(t) };
    }
    None
}

/// Does this library offer the versions and functions asked of it?
fn offers<'a>(e: &Elf, versions: impl IntoIterator<Item = &'a String>, functions: impl IntoIterator<Item = &'a String>) -> bool {
    // (without versions at all it is compared by its symbols: `symbols`)
    e.verdef.is_empty()
        || (versions.into_iter().all(|v| e.verdef.contains(v)) && functions.into_iter().all(|f| e.defined.contains(f)))
}

struct Solver<'a> {
    objs: Vec<Obj>,
    own: HashMap<String, PathBuf>,
    system: HashMap<String, PathBuf>,
    system_elf: HashMap<String, Option<Rc<Elf>>>,
    asked: HashSet<String>,
    bundle: BTreeMap<String, PathBuf>,
    report: Report,
    src: &'a mut dyn Source,
}

impl Solver<'_> {
    fn system_elf(&mut self, soname: &str) -> Option<Rc<Elf>> {
        if !self.system_elf.contains_key(soname) {
            let e = self.system.get(soname).and_then(|p| elf::read(p)).map(Rc::new);
            self.system_elf.insert(soname.into(), e);
        }
        self.system_elf[soname].clone()
    }

    /// Have the system's (Debian's) copies of these ready.
    fn ask_system(&mut self, sonames: Vec<String>) {
        let new: Vec<String> = sonames.into_iter().filter(|s| self.asked.insert(s.clone())).collect();
        if !new.is_empty() {
            for (s, p) in self.src.system(&new) {
                self.system_elf.remove(&s);
                self.system.insert(s, p);
            }
        }
    }

    /// Take a library from Arch.
    fn take(&mut self, soname: &str) -> bool {
        if self.bundle.contains_key(soname) {
            return true;
        }
        let Some((path, from)) = self.src.arch(soname) else { return false };
        let Some(e) = elf::read(&path) else { return false };
        self.report.bytes += fs::metadata(&path).map_or(0, |m| m.len());
        self.report.added.insert(soname.into(), from);
        self.bundle.insert(soname.into(), path.clone());
        self.objs.push(Obj { path, elf: Rc::new(e), kind: Kind::Added });
        true
    }

    /// Is a library of the same family in the bundle?
    fn split_family(&self, soname: &str) -> bool {
        FAMILIES.iter().any(|f| soname.starts_with(f) && self.bundle.keys().any(|b| b.starts_with(f)))
    }

    fn bundled_elf(&self, soname: &str) -> Option<Rc<Elf>> {
        let p = self.bundle.get(soname)?;
        self.objs.iter().find(|o| o.path == *p).map(|o| o.elf.clone())
    }

    /// The C library from Arch, whole.
    fn take_glibc(&mut self) -> bool {
        self.report.glibc = true;
        self.take("libc.so.6") && self.take(LOADER) && {
            for l in GLIBC {
                let _ = self.take(l);
            }
            true
        }
    }

    /// The package's files that its programs load, directly or through
    /// others. The rest are plugins, loaded only if they fit (Chromium's
    /// Qt look). All of them in a package without programs.
    fn loaded(&self) -> HashSet<PathBuf> {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut queue: Vec<&Obj> = self.objs.iter().filter(|o| o.kind == Kind::Own && o.elf.interp.is_some()).collect();
        if queue.is_empty() {
            return self.objs.iter().filter(|o| o.kind == Kind::Own).map(|o| o.path.clone()).collect();
        }
        while let Some(o) = queue.pop() {
            if seen.insert(o.path.clone()) {
                let own = o.elf.needed.iter().filter_map(|n| self.own.get(plain(n)));
                queue.extend(own.filter_map(|p| self.objs.iter().find(|x| x.path == *p)));
            }
        }
        seen
    }

    /// Libraries that are missing or lack a version somebody needs: one
    /// round. True when something was added (whose own needs come next).
    fn round(&mut self) -> bool {
        let loaded = self.loaded();
        // libraries that only plugins of the package need
        let mut needed_for_sure: HashSet<String> = HashSet::new();
        for o in self.objs.iter().filter(|o| o.kind != Kind::Own || loaded.contains(&o.path)) {
            needed_for_sure.extend(o.elf.needed.iter().map(|n| plain(n).to_string()));
        }
        // library → versions, the file that needs it, needed by more than an extra
        let mut need: BTreeMap<String, (BTreeSet<String>, PathBuf, bool)> = BTreeMap::new();
        for o in &self.objs {
            let firm = o.kind != Kind::Extra;
            for n in &o.elf.needed {
                let e = need.entry(plain(n).into()).or_insert_with(|| (BTreeSet::new(), o.path.clone(), firm));
                e.2 |= firm;
            }
            for (l, v) in &o.elf.verneed {
                let e = need.entry(plain(l).into()).or_insert_with(|| (BTreeSet::new(), o.path.clone(), firm));
                e.0.insert(v.clone());
            }
        }
        need.retain(|s, _| !self.own.contains_key(s) && !self.bundle.contains_key(s));
        self.ask_system(need.keys().cloned().collect());
        self.report.missing.clear();
        let mut changed = false;
        for s in need.keys() {
            self.system_elf(s);
        }
        for (s, (versions, who, firm)) in need {
            if self.bundle.contains_key(&s) {
                continue;
            }
            let have = self.system.contains_key(&s);
            let functions = self.objs.iter().filter_map(|o| o.elf.wants.get(&s)).flatten();
            let good = match self.system_elf.get(&s).cloned().flatten() {
                Some(e) if GLIBC.contains(&s.as_str()) => versions.iter().all(|v| e.verdef.contains(v)),
                Some(e) => offers(&e, &versions, functions),
                None => false,
            };
            if have && good && !self.split_family(&s) {
                continue;
            }
            // A whole newer Qt (150 MB) for a plugin alone: Debian's stays,
            // and the program goes on without that plugin.
            if have && FAMILIES.iter().any(|f| s.starts_with(f)) && !needed_for_sure.contains(&s) && !self.split_family(&s) {
                continue;
            }
            if GLIBC.contains(&s.as_str()) {
                if have && self.take_glibc() {
                    changed = true;
                } else {
                    self.report.missing.push((s, who));
                }
            } else if self.take(&s) {
                changed = true;
            } else if firm && !have && self.src.older(&s) {
                self.asked.remove(&s);
                changed = true;
            } else if firm {
                self.report.missing.push((s, who));
            }
        }
        changed
    }

    /// Everything a file loads: (name, its contents).
    fn closure(&mut self, start: &Elf) -> Vec<(String, Rc<Elf>)> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue: Vec<String> = start.needed.clone();
        let mut out = Vec::new();
        let mut i = 0;
        while i < queue.len() {
            let s = plain(&queue[i]).to_string();
            i += 1;
            if !seen.insert(s.clone()) {
                continue;
            }
            let e = if let Some(p) = self.own.get(&s).or_else(|| self.bundle.get(&s)) {
                self.objs.iter().find(|o| o.path == *p).map(|o| o.elf.clone())
            } else {
                self.ask_system(vec![s.clone()]);
                self.system_elf(&s)
            };
            if let Some(e) = e {
                queue.extend(e.needed.iter().cloned());
                out.push((s, e));
            }
        }
        out
    }

    /// Libraries without version marks: a program can need a function that
    /// Debian's older copy does not have. Looks for every function the
    /// programs and the added libraries use, and takes Arch's copy of the
    /// library that has it. True when something was added.
    fn symbols(&mut self) -> bool {
        let programs: Vec<Rc<Elf>> = self
            .objs
            .iter()
            .filter(|o| o.kind == Kind::Own && o.elf.interp.is_some())
            .take(60)
            .map(|o| o.elf.clone())
            .collect();
        let mut wanted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new(); // library → functions
        let mut unfit: BTreeSet<String> = BTreeSet::new();
        for p in programs {
            let all = self.closure(&p);
            // Debian's libraries now run with the added ones: they must fit.
            for (s, e) in all.iter().filter(|(s, _)| !self.own.contains_key(s) && !self.bundle.contains_key(s)) {
                let fits = e.needed.iter().filter_map(|n| Some((n, self.bundled_elf(plain(n))?))).all(|(n, b)| {
                    let versions = e.verneed.iter().filter(|(l, _)| l == n).map(|(_, v)| v);
                    offers(&b, versions, e.wants.get(n).into_iter().flatten())
                });
                if (!fits || self.split_family(s)) && !GLIBC.contains(&s.as_str()) {
                    unfit.insert(s.clone());
                }
            }
            let mut offered: HashSet<&str> = p.defined.iter().map(String::as_str).collect();
            offered.extend(all.iter().flat_map(|(_, e)| e.defined.iter().map(String::as_str)));
            let checked = all.iter().filter(|(s, _)| self.own.contains_key(s) || self.bundle.contains_key(s));
            for e in std::iter::once(&p).chain(checked.map(|(_, e)| e)) {
                for u in e.undefined.iter().filter(|u| !offered.contains(u.as_str())) {
                    // one of the libraries it names should have had it
                    for n in e.needed.iter().map(|n| plain(n)) {
                        if !self.own.contains_key(n) && !self.bundle.contains_key(n) && !GLIBC.contains(&n) {
                            wanted.entry(n.into()).or_default().insert(u.clone());
                        }
                    }
                }
            }
        }
        let mut changed = false;
        for lib in unfit {
            changed |= !self.bundle.contains_key(&lib) && self.take(&lib);
        }
        for (lib, functions) in wanted {
            if self.bundle.contains_key(&lib) || !self.system.contains_key(&lib) {
                continue;
            }
            let Some((path, _)) = self.src.arch(&lib) else { continue };
            if elf::read(&path).is_some_and(|e| functions.iter().any(|f| e.defined.contains(f))) {
                changed |= self.take(&lib);
            }
        }
        changed
    }
}

/// Does the package have anything to start: a command, an application in
/// the menu, a service, an app of its own in /opt?
fn has_command(root: &Path) -> bool {
    let any = |d: &str| fs::read_dir(root.join(d)).is_ok_and(|mut e| e.next().is_some());
    ["usr/bin", "usr/sbin", "usr/games", "usr/share/applications", "usr/lib/systemd", "opt"].iter().any(|d| any(d))
}

/// Compiled modules for another Python, Perl or Ruby than Debian 13's are
/// of no use here (a build on this system makes the right ones).
fn other_interpreter(root: &Path, all: &[PathBuf]) -> Option<String> {
    for f in all {
        let p = shown(root, f);
        if let Some((_, r)) = p.split_once(".cpython-3")
            && let Some((minor, _)) = r.split_once('-')
            && p.ends_with(".so")
        {
            // (3.13's modules, also of a "t" or "d" build)
            if !minor.starts_with(PYTHON) {
                return Some(format!("its Python modules are for Python 3.{minor}, Debian 13 has 3.{PYTHON}"));
            }
        } else if p.ends_with(".so") && (p.starts_with("/usr/lib/perl5/") || p.starts_with("/usr/lib/ruby/")) {
            return Some("its compiled Perl or Ruby modules are for Arch's version".into());
        }
    }
    None
}
const PYTHON: &str = "13";

/// Adapt the package unpacked in `root`. Err: it cannot work here, and why.
pub fn bundle(root: &Path, name: &str, src: &mut dyn Source) -> Result<Report, String> {
    let mut all = Vec::new();
    files(root, &mut all);
    if let Some(why) = other_interpreter(root, &all) {
        return Err(why);
    }
    let objs: Vec<Obj> =
        all.into_iter().filter_map(|p| elf::read(&p).map(|e| Obj { path: p, elf: Rc::new(e), kind: Kind::Own })).collect();
    if objs.is_empty() {
        return Ok(Report::default());
    }
    let mut own = library_names(root);
    for o in &objs {
        if let Some(s) = &o.elf.soname {
            own.entry(s.clone()).or_insert_with(|| o.path.clone());
        }
    }
    let mut s = Solver {
        objs,
        own,
        system: HashMap::new(),
        system_elf: HashMap::new(),
        asked: HashSet::new(),
        bundle: BTreeMap::new(),
        report: Report::default(),
        src,
    };
    // Every round can bring libraries with needs of their own.
    let mut extras: Vec<(PathBuf, String)> = Vec::new();
    for _ in 0..40 {
        while s.round() {}
        if s.symbols() {
            continue;
        }
        if s.bundle.is_empty() {
            break;
        }
        // Qt's plugins, once its libraries are settled.
        let names: Vec<String> = s.bundle.keys().cloned().collect();
        let new: Vec<_> = s.src.extras(&names).into_iter().filter(|x| !extras.contains(x)).collect();
        if new.is_empty() {
            break;
        }
        for (p, _) in &new {
            if let Some(e) = elf::read(p) {
                s.objs.push(Obj { path: p.clone(), elf: Rc::new(e), kind: Kind::Extra });
            }
        }
        extras.extend(new);
    }
    if let Some((l, _)) = s.report.missing.iter().find(|(l, _)| GLIBC.contains(&l.as_str())) {
        return Err(format!("it was built for a newer C library ({l}) than Debian's, and Arch's could not be fetched"));
    }
    if s.bundle.is_empty() {
        return Ok(s.report);
    }
    let programs = s.objs.iter().any(|o| o.kind == Kind::Own && o.elf.interp.is_some());
    if !programs || !has_command(root) {
        // Its users are programs of other packages (the .NET runtime, whose
        // only program of its own is a crash helper). Each of them has one
        // copy of a library, loaded first: Debian's.
        let libc = "libc.so.6".to_string();
        let first = s.bundle.keys().find(|l| s.system.contains_key(*l));
        if let Some(l) = if s.report.glibc { Some(&libc) } else { first } {
            return Err(format!("it is a part for other programs, built for a newer {l} than Debian's"));
        }
    }
    apply(root, name, s, &extras)
}

/// Copy the libraries into the package and point its programs at them.
fn apply(root: &Path, name: &str, s: Solver, extras: &[(PathBuf, String)]) -> Result<Report, String> {
    let Solver { objs, own, system, bundle, mut report, .. } = s;
    let place = format!("{BASE}/{name}");
    let dir = root.join(&place).join("lib");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot write {}: {e}", dir.display()))?;
    for (soname, from) in &bundle {
        let to = dir.join(soname);
        fs::copy(from, &to).map_err(|e| format!("cannot copy {soname}: {e}"))?;
        let mode = if soname == LOADER { 0o755 } else { 0o644 };
        let _ = fs::set_permissions(&to, fs::Permissions::from_mode(mode));
        // A search path of its own would come before the program's.
        let e = elf::read(&to).unwrap_or_default();
        if e.rpath.is_some() || e.runpath.is_some() || e.needed.iter().any(|n| n.contains('/')) {
            patchelf(&to, None, "$ORIGIN", &e.needed)?;
        }
    }
    let lib_dir = format!("/{place}/lib");
    let loader = report.glibc.then(|| format!("{lib_dir}/{LOADER}"));

    // Which files lead to an added library, directly or through others?
    let by_path: HashMap<&Path, &Rc<Elf>> = objs.iter().map(|o| (o.path.as_path(), &o.elf)).collect();
    let uses = |start: &Elf| {
        let (mut seen, mut queue) = (HashSet::new(), start.needed.clone());
        while let Some(n) = queue.pop() {
            let n = plain(&n).to_string();
            if bundle.contains_key(&n) {
                return true;
            }
            if seen.insert(n.clone())
                && let Some(e) = own.get(&n).and_then(|p| by_path.get(p.as_path()))
            {
                queue.extend(e.needed.iter().cloned());
            }
        }
        false
    };
    let mut patched = Vec::new();
    for o in objs.iter().filter(|o| o.kind == Kind::Own) {
        let program = o.elf.interp.is_some();
        let direct = o.elf.needed.iter().any(|n| bundle.contains_key(plain(n)));
        if !(if program { report.glibc || uses(&o.elf) } else { direct }) {
            continue;
        }
        if o.elf.trailing {
            return Err(format!("{} carries data behind its program code and cannot be adapted", shown(root, &o.path)));
        }
        let old = o.elf.rpath.as_deref().or(o.elf.runpath.as_deref()).unwrap_or("");
        let mut path: Vec<&str> = old.split(':').filter(|p| !p.is_empty()).collect();
        path.push(&lib_dir);
        patchelf(&o.path, if program { loader.as_deref() } else { None }, &path.join(":"), &o.elf.needed)?;
        if program {
            patched.push(o.path.clone());
        }
    }

    // What the added libraries load by themselves (Qt's plugins), unless
    // it lacks something: they are tried one by one, and only noise then.
    let has = |n: &String| {
        let n = plain(n);
        bundle.contains_key(n) || own.contains_key(n) || system.contains_key(n)
    };
    for (from, to) in extras {
        let e = by_path.get(from.as_path());
        if e.is_some_and(|e| !e.needed.iter().all(has)) {
            continue;
        }
        let to = root.join(&place).join(to);
        let copied = to.parent().map(fs::create_dir_all).transpose().and_then(|_| fs::copy(from, &to));
        report.bytes += copied.map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
        if let Some(e) = e {
            let l = if e.interp.is_some() { loader.as_deref() } else { None };
            if l.is_some() || e.interp.is_some() || e.rpath.is_some() || e.runpath.is_some() {
                patchelf(&to, l, &lib_dir, &e.needed)?;
            }
        }
    }

    // Directories the loader is to search while the package is not in its
    // place yet: the added libraries, the package's own, the system's.
    let mut dirs: Vec<String> = vec![dir.display().to_string()];
    for p in own.values().chain(system.values()).filter_map(|p| p.parent()) {
        let d = p.display().to_string();
        if !dirs.contains(&d) && !d.contains(':') {
            dirs.push(d);
        }
    }
    for p in &patched {
        starts(p, &dirs, report.glibc, &report.missing).map_err(|e| format!("{}: {e}", shown(root, p)))?;
    }
    let mut note = String::from("# libraries added by zyvon OS for this package only: library, Arch package, version\n");
    for (l, from) in &report.added {
        note += &format!("{l} {from}\n");
    }
    let _ = fs::write(root.join(&place).join("libraries"), note);
    Ok(report)
}

fn shown(root: &Path, p: &Path) -> String {
    format!("/{}", p.strip_prefix(root).unwrap_or(p).display())
}

/// Set a file's search path (and loader), and turn libraries it asks for by
/// their full path into plain names.
fn patchelf(file: &Path, loader: Option<&str>, path: &str, needed: &[String]) -> Result<(), String> {
    let mut c = Command::new("patchelf");
    if let Some(l) = loader {
        c.args(["--set-interpreter", l]);
    }
    for n in needed.iter().filter(|n| n.contains('/')) {
        c.args(["--replace-needed", n, plain(n)]);
    }
    // RPATH, not RUNPATH: it also counts for the libraries' libraries.
    c.args(["--force-rpath", "--set-rpath", path]);
    match c.arg(file).stdin(Stdio::null()).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("{}: {}", file.display(), String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("patchelf: {e}")),
    }
}

/// Let the loader itself resolve a program (nothing of it runs): whatever
/// it still misses and we did not know about means it would not start.
fn starts(program: &Path, dirs: &[String], glibc: bool, known: &[(String, PathBuf)]) -> Result<(), String> {
    let loader = if glibc { Path::new(&dirs[0]).join(LOADER) } else { PathBuf::from(SYSTEM_LOADER) };
    // (as ldd does it)
    let o = Command::new(&loader)
        .args(["--library-path", &dirs.join(":")])
        .arg(program)
        .env("LD_TRACE_LOADED_OBJECTS", "1")
        .env("LD_WARN", "yes")
        .env("LD_BIND_NOW", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", loader.display()))?;
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    match loader_complaint(&text, known) {
        Some(c) => Err(c),
        None if o.status.success() || !known.is_empty() => Ok(()),
        None if text.contains("GNU_PROPERTY_1_NEEDED_INDIRECT_EXTERN_ACCESS") => {
            // (Arch's Qt 6 under a program that Debian or Ubuntu built)
            Err("it was built in a way that does not fit Arch's copy of a library it needs".into())
        }
        None => Err(text.lines().last().unwrap_or("the loader refused it").into()),
    }
}

/// The first complaint in the loader's list that is not about a library
/// already known to be missing.
fn loader_complaint(text: &str, known: &[(String, PathBuf)]) -> Option<String> {
    for l in text.lines() {
        let l = l.trim();
        if let Some(lib) = l.strip_suffix(" => not found") {
            if !known.iter().any(|(k, _)| k == lib) {
                return Some(format!("{lib} not found"));
            }
        } else if (l.contains("version `") && l.contains("not found")) || l.starts_with("symbol lookup error") {
            return Some(l.to_string());
        } else if let Some(s) = l.strip_prefix("undefined symbol: ")
            && known.is_empty()
        {
            return Some(format!("undefined symbol {}", s.split_whitespace().next().unwrap_or(s)));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_loader_says() {
        let ok = "\tlinux-vdso.so.1 (0x0)\n\tlibz.so.1 => /lib/libz.so.1 (0x1)\n";
        assert_eq!(loader_complaint(ok, &[]), None);
        let miss = "\tlibfoo.so.2 => not found\nundefined symbol: foo (./x)\n";
        assert_eq!(loader_complaint(miss, &[]).unwrap(), "libfoo.so.2 not found");
        assert_eq!(loader_complaint(miss, &[("libfoo.so.2".into(), "x".into())]), None);
        assert!(loader_complaint("./x: /lib/libc.so.6: version `GLIBC_2.44' not found (required by ./x)\n", &[]).is_some());
        assert_eq!(loader_complaint("undefined symbol: bar\t(./x)\n", &[]).unwrap(), "undefined symbol bar");
    }

    /// Libraries built with the compiler here: "system" ones and "Arch" ones.
    struct Fake {
        dir: PathBuf,
        older: Vec<String>,
    }
    impl Source for Fake {
        fn system(&mut self, s: &[String]) -> HashMap<String, PathBuf> {
            let mut m = HashMap::new();
            for n in s {
                let p = self.dir.join("system").join(n);
                let real = PathBuf::from("/lib/x86_64-linux-gnu").join(n);
                if p.exists() {
                    m.insert(n.clone(), p);
                } else if real.exists() {
                    m.insert(n.clone(), real);
                }
            }
            m
        }
        fn arch(&mut self, s: &str) -> Option<(PathBuf, String)> {
            let p = self.dir.join("arch").join(s);
            p.exists().then(|| (p, "pkg 1-1".to_string()))
        }
        fn older(&mut self, s: &str) -> bool {
            self.older.push(s.into());
            fs::rename(self.dir.join("older").join(s), self.dir.join("system").join(s)).is_ok()
        }
        fn extras(&mut self, _: &[String]) -> Vec<(PathBuf, String)> {
            Vec::new()
        }
    }

    fn cc(args: &[&str], src: &str, dir: &Path) -> bool {
        let f = dir.join("t.c");
        fs::write(&f, src).unwrap();
        Command::new("cc").current_dir(dir).args(args).arg(&f).status().is_ok_and(|s| s.success())
    }

    #[test]
    fn a_program_gets_what_the_system_lacks() {
        let has = |t: &str| Command::new(t).arg("--version").output().is_ok();
        if !has("cc") || !has("patchelf") {
            eprintln!("skipped: needs cc and patchelf");
            return;
        }
        let d = std::env::temp_dir().join(format!("pkx-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for x in ["system", "arch", "older", "root/usr/bin", "root/opt/app/lib"] {
            fs::create_dir_all(d.join(x)).unwrap();
        }
        // libnew: only Arch has it, and it needs libdeep (only Arch too).
        // libver: the system's lacks version V2. libsym: no versions, the
        // system's lacks a function. libold: only an older release has it.
        // libfine: the system's is good enough, although Arch has one.
        // libown: comes with the package.
        let so = |name: &str, place: &str, src: &str, extra: &[&str]| {
            let (soname, out) = (format!("-Wl,-soname,{name}"), format!("{place}/{name}"));
            let mut a = vec!["-shared", "-fPIC", "-o", &out, &soname];
            a.extend(extra);
            assert!(cc(&a, src, &d), "{name}");
        };
        so("libdeep.so.1", "arch", "int deep(void) { return 1; }", &[]);
        so("libnew.so.4", "arch", "int deep(void); int new4(void) { return deep(); }", &["-Wl,--no-as-needed", "arch/libdeep.so.1"]);
        fs::write(d.join("v1"), "V1 { global: ver1; local: *; };\n").unwrap();
        fs::write(d.join("v2"), "V1 { global: ver1; local: *; };\nV2 { global: ver2; } V1;\n").unwrap();
        so("libver.so.1", "system", "int ver1(void) { return 1; }", &["-Wl,--version-script,v1"]);
        so("libver.so.1", "arch", "int ver1(void) { return 1; } int ver2(void) { return 2; }", &["-Wl,--version-script,v2"]);
        so("libsym.so.1", "system", "int sym1(void) { return 1; }", &[]);
        so("libsym.so.1", "arch", "int sym1(void) { return 1; } int sym2(void) { return 2; }", &[]);
        // libdat: the program uses its data, not a function (it then looks
        // as if the program had it itself).
        so("libdat.so.1", "system", "int dat1 = 1;", &[]);
        so("libdat.so.1", "arch", "int dat1 = 1; int dat2 = 2;", &[]);
        so("libold.so.7", "older", "int old7(void) { return 7; }", &[]);
        so("libfine.so.1", "system", "int fine(void) { return 1; }", &[]);
        so("libfine.so.1", "arch", "int fine(void) { return 1; }", &[]);
        so("libown.so.1", "root/opt/app/lib", "int own(void) { return 1; }", &[]);
        let main = "int new4(void), ver2(void), sym2(void), old7(void), fine(void), own(void); extern int dat2;\nint main(void) { return !(new4() == 1 && ver2() == 2 && sym2() == 2 && old7() == 7 && fine() == 1 && own() == 1 && dat2 == 2); }";
        let link = [
            "-o", "root/usr/bin/app", "-Wl,--no-as-needed", "-Wl,--allow-shlib-undefined", "-Wl,-rpath,/opt/app/lib",
            "arch/libnew.so.4", "arch/libver.so.1", "arch/libsym.so.1", "older/libold.so.7", "arch/libfine.so.1",
            "root/opt/app/lib/libown.so.1", "arch/libdat.so.1", "-fno-pie", "-no-pie", "-x", "c",
        ];
        assert!(cc(&link, main, &d));

        let mut src = Fake { dir: d.clone(), older: Vec::new() };
        let r = bundle(&d.join("root"), "app", &mut src).unwrap();
        assert_eq!(src.older, ["libold.so.7"]);
        assert!(r.missing.is_empty() && !r.glibc && r.added.len() == 5 && r.bytes > 0, "{r:?}");
        let lib = d.join("root/usr/lib/zyvon-libs/app/lib");
        let mut got: Vec<String> =
            fs::read_dir(&lib).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        got.sort();
        assert_eq!(got, ["libdat.so.1", "libdeep.so.1", "libnew.so.4", "libsym.so.1", "libver.so.1"]);
        let e = elf::read(&d.join("root/usr/bin/app")).unwrap();
        assert_eq!(e.rpath.as_deref(), Some("/opt/app/lib:/usr/lib/zyvon-libs/app/lib"));
        assert!(e.runpath.is_none());
        // and it runs
        let path = format!("{}:{}:{}", lib.display(), d.join("root/opt/app/lib").display(), d.join("system").display());
        let run = Command::new(d.join("root/usr/bin/app")).env("LD_LIBRARY_PATH", path).status().unwrap();
        assert!(run.success(), "{run:?} {r:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_plugin_alone_does_not_bring_a_newer_qt() {
        let has = |t: &str| Command::new(t).arg("--version").output().is_ok();
        if !has("cc") || !has("patchelf") {
            eprintln!("skipped: needs cc and patchelf");
            return;
        }
        let d = std::env::temp_dir().join(format!("pkx-bundle-plug-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for x in ["system", "arch", "root/usr/bin", "root/usr/lib/app"] {
            fs::create_dir_all(d.join(x)).unwrap();
        }
        fs::write(d.join("v1"), "Qt_6 { global: q1; local: *; };\n").unwrap();
        fs::write(d.join("v2"), "Qt_6 { global: q1; local: *; };\nQt_6.10 { global: q2; } Qt_6;\n").unwrap();
        let soname = "-Wl,-soname,libQt6Core.so.6";
        assert!(cc(&["-shared", "-fPIC", "-o", "system/libQt6Core.so.6", soname, "-Wl,--version-script,v1"], "int q1(void) { return 1; }", &d));
        assert!(cc(&["-shared", "-fPIC", "-o", "arch/libQt6Core.so.6", soname, "-Wl,--version-script,v2"], "int q1(void) { return 1; } int q2(void) { return 2; }", &d));
        let q2 = "int q2(void); int shim(void) { return q2(); }";
        let shim = ["-shared", "-fPIC", "-o", "root/usr/lib/app/libqt6_shim.so", "-Wl,--no-as-needed", "arch/libQt6Core.so.6", "-x", "c"];
        assert!(cc(&shim, q2, &d));
        assert!(cc(&["-o", "root/usr/bin/app"], "int main(void) { return 0; }", &d));
        let mut src = Fake { dir: d.clone(), older: Vec::new() };
        let r = bundle(&d.join("root"), "app", &mut src).unwrap();
        assert!(r.added.is_empty() && r.missing.is_empty(), "{r:?}");
        // The program itself needs it: then it comes.
        let prog = ["-o", "root/usr/bin/app", "-Wl,--no-as-needed", "arch/libQt6Core.so.6", "-x", "c"];
        assert!(cc(&prog, "int q2(void); int main(void) { return q2() != 2; }", &d));
        let r = bundle(&d.join("root"), "app", &mut src).unwrap();
        assert!(r.added.contains_key("libQt6Core.so.6"), "{r:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_program_for_a_newer_c_library_gets_it_whole() {
        let has = |t: &str| Command::new(t).arg("--version").output().is_ok();
        let real = Path::new("/lib/x86_64-linux-gnu");
        if !has("cc") || !has("patchelf") || !real.join("libc.so.6").exists() {
            eprintln!("skipped: needs cc, patchelf and Debian's library directory");
            return;
        }
        let d = std::env::temp_dir().join(format!("pkx-bundle-libc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for x in ["system", "arch", "older", "root/usr/bin", "root/usr/lib/plug"] {
            fs::create_dir_all(d.join(x)).unwrap();
        }
        // "Arch" has the C library of this computer; the "system" one is a
        // stub without any version.
        for l in ["libc.so.6", "libm.so.6", LOADER] {
            fs::copy(real.join(l), d.join("arch").join(l)).unwrap();
        }
        assert!(cc(&["-shared", "-fPIC", "-nostdlib", "-Wl,-soname,libc.so.6", "-o", "system/libc.so.6"], "int x;", &d));
        assert!(cc(&["-o", "root/usr/bin/app"], "#include <stdio.h>\nint main(void) { return puts(\"hi\") < 0; }", &d));
        let mut src = Fake { dir: d.clone(), older: Vec::new() };
        let r = bundle(&d.join("root"), "app", &mut src).unwrap();
        assert!(r.glibc && r.added.contains_key("libc.so.6") && r.added.contains_key(LOADER), "{r:?}");
        let e = elf::read(&d.join("root/usr/bin/app")).unwrap();
        assert_eq!(e.interp.as_deref(), Some("/usr/lib/zyvon-libs/app/lib/ld-linux-x86-64.so.2"));
        let lib = d.join("root/usr/lib/zyvon-libs/app/lib");
        let run = Command::new(lib.join(LOADER)).arg("--library-path").arg(&lib).arg(d.join("root/usr/bin/app")).output();
        assert_eq!(run.unwrap().stdout, b"hi\n");
        // A part for other programs cannot bring a C library of its own.
        fs::remove_dir_all(d.join("root/usr")).unwrap();
        fs::create_dir_all(d.join("root/usr/lib/plug")).unwrap();
        assert!(cc(&["-shared", "-fPIC", "-o", "root/usr/lib/plug/p.so"], "#include <stdio.h>\nint p(void) { return puts(\"hi\"); }", &d));
        assert!(bundle(&d.join("root"), "plug", &mut src).unwrap_err().contains("part for other programs"));
        // Nor does a helper program change that when nothing starts it.
        fs::create_dir_all(d.join("root/usr/share/net")).unwrap();
        assert!(cc(&["-o", "root/usr/share/net/createdump"], "#include <stdio.h>\nint main(void) { return puts(\"hi\") < 0; }", &d));
        assert!(bundle(&d.join("root"), "plug", &mut src).unwrap_err().contains("part for other programs"));
        // Nor do modules for another Python work.
        fs::write(d.join("root/usr/lib/plug/_x.cpython-314-x86_64-linux-gnu.so"), "").unwrap();
        assert!(bundle(&d.join("root"), "py", &mut src).unwrap_err().contains("for Python 3.14, Debian 13 has 3.13"));
        fs::rename(
            d.join("root/usr/lib/plug/_x.cpython-314-x86_64-linux-gnu.so"),
            d.join("root/usr/lib/plug/_x.cpython-313-x86_64-linux-gnu.so"),
        )
        .unwrap();
        assert!(bundle(&d.join("root"), "py", &mut src).unwrap_err().contains("part for other programs"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn nothing_is_touched_when_nothing_is_missing() {
        let d = std::env::temp_dir().join(format!("pkx-bundle-ok-{}", std::process::id()));
        fs::create_dir_all(d.join("usr/bin")).unwrap();
        let me = std::env::current_exe().unwrap();
        fs::copy(&me, d.join("usr/bin/x")).unwrap();
        fs::write(d.join("usr/bin/script"), "#!/bin/sh\n").unwrap();
        let mut src = Fake { dir: d.join("none"), older: Vec::new() };
        let r = bundle(&d, "x", &mut src).unwrap();
        assert!(r.added.is_empty() && r.missing.is_empty(), "{r:?}");
        assert_eq!(fs::read(&me).unwrap(), fs::read(d.join("usr/bin/x")).unwrap());
        assert!(!d.join("usr/lib/zyvon-libs").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
