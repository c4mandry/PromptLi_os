//! A downloaded .deb (or a vendor's, through deb-get) made for another
//! release: what it needs and Debian 13 does not have is added first, from
//! an older Debian or Ubuntu release (libssl1.1, libicu72). One made for a
//! newer release gets the newer libraries put into it (bundle.rs).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::debian::{harmless, install_files, older_plan, parse_dep, unfulfilled};

fn field(file: &Path, name: &str) -> String {
    let o = Command::new("dpkg-deb").arg("-f").arg(file).arg(name).output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).trim().replace('\n', " ")).unwrap_or_default()
}

/// Everything a package depends on, as one list.
fn needs(file: &Path) -> String {
    let all = [field(file, "Pre-Depends"), field(file, "Depends")];
    all.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

/// Is this dependency about a library ("libssl4 (>= 4.0)")? Only those can
/// be put into the package.
fn is_library(dep: &str) -> bool {
    dep.split('|').all(|a| {
        let n = parse_dep(a).0;
        n.starts_with("lib") && !n.ends_with("-dev") && !n.ends_with("-bin") && !n.contains("-perl")
    })
}

/// The dependency list without `drop`; a package Debian 13 has too old
/// stays, without the version.
fn without(list: &str, drop: &[String], known: &dyn Fn(&str) -> bool) -> String {
    let mut out: Vec<String> = Vec::new();
    for d in list.split(',').map(str::trim).filter(|d| !d.is_empty()) {
        if !drop.iter().any(|x| x == d) {
            out.push(d.into());
        } else if let Some(n) = d.split('|').map(|a| parse_dep(a).0).find(|n| known(n)) {
            out.push(n);
        }
    }
    out.dedup();
    out.join(", ")
}

/// `text` (a control file) with these fields replaced; an empty one goes.
fn set_fields(text: &str, fields: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for l in text.lines() {
        if l.starts_with([' ', '\t']) {
            if !skipping {
                out += &format!("{l}\n");
            }
            continue;
        }
        let hit = l.split_once(':').and_then(|(k, _)| fields.iter().find(|(f, _)| f.eq_ignore_ascii_case(k)));
        skipping = hit.is_some();
        match hit {
            Some((k, v)) if !v.is_empty() => out += &format!("{k}: {v}\n"),
            Some(_) => {}
            None => out += &format!("{l}\n"),
        }
    }
    out
}

/// The package with the newer libraries it needs inside.
fn adapted(file: &Path, lacking: &[String]) -> Result<PathBuf, String> {
    let name = field(file, "Package");
    let dir = PathBuf::from(format!("/var/tmp/pkx-deb-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot write to /var/tmp: {e}"))?;
    let root = dir.join("root");
    let done = (|| {
        let ok = Command::new("dpkg-deb").arg("-R").arg(file).arg(&root).status().is_ok_and(|s| s.success());
        if !ok {
            return Err("it cannot be unpacked".to_string());
        }
        if !crate::libs::bundle_dir(&root, &name)? {
            return Err("a library it needs is nowhere to be had".into());
        }
        let control = root.join("DEBIAN/control");
        let text = fs::read_to_string(&control).map_err(|e| e.to_string())?;
        let known = |n: &str| crate::pkg_in_apt(n);
        let fields: Vec<(&str, String)> = ["Pre-Depends", "Depends"]
            .into_iter()
            .map(|f| (f, without(&field(file, f), lacking, &known)))
            .collect();
        fs::write(&control, set_fields(&text, &fields)).map_err(|e| e.to_string())?;
        let out = dir.join(format!("{name}.deb"));
        // (gzip-like speed: it is installed at once and thrown away)
        let ok = Command::new("dpkg-deb").args(["-Zzstd", "-z3", "-b"]).arg(&root).arg(&out).output();
        if !ok.is_ok_and(|o| o.status.success()) {
            return Err("it could not be packed again".into());
        }
        let _ = fs::remove_dir_all(&root);
        Ok(out)
    })();
    if done.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    done
}

/// Install a .deb file, with what Debian 13 lacks for it.
pub fn install(file: &Path, apt_flags: &[&str]) -> i32 {
    let mut file = file.to_path_buf();
    let mut temporary = None;
    let lacking = unfulfilled(&needs(&file));
    if !lacking.is_empty() {
        let name = field(&file, "Package");
        println!("[pkx] {name} needs {}, which Debian 13 does not have", lacking.join(", "));
        let older = older_plan(&lacking);
        let from_older = match &older {
            Ok(plan) if !plan.is_empty() => {
                let names: Vec<String> = plan.iter().map(|p| format!("{} {}", p.name, p.version)).collect();
                println!("[pkx] adding from an older release: {}", names.join(", "));
                install_files(plan)
            }
            Ok(_) => true,
            Err(_) => false,
        };
        if !from_older && lacking.iter().all(|d| is_library(d)) {
            println!("[pkx] putting the libraries it lacks into the package itself…");
            match adapted(&file, &lacking) {
                Ok(f) => {
                    temporary = f.parent().map(Path::to_path_buf);
                    file = f;
                }
                Err(why) => eprintln!("  [!] {name}: {why}"),
            }
        } else if let Err(why) = older {
            eprintln!("  [!] {name}: {why}");
        }
    }
    let arg = if file.is_absolute() { file.display().to_string() } else { format!("./{}", file.display()) };
    let mut argv = vec!["install"];
    argv.extend(apt_flags);
    argv.push(&arg);
    let rc = crate::apt(&argv);
    if let Some(d) = temporary {
        let _ = fs::remove_dir_all(d);
    }
    rc
}

/// deb-get could not install an app: its vendor's package, downloaded, and
/// installed with what it lacks. False when that is not why it failed.
pub fn rescue(pkg: &str) -> bool {
    let dir = PathBuf::from(format!("/var/tmp/pkx-vendor-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    // (a repository was added: apt can fetch it; else deb-get kept the file)
    let _ = Command::new("apt-get").args(["-qq", "download", pkg]).current_dir(&dir).output();
    let mut debs: Vec<PathBuf> = Vec::new();
    for d in [dir.as_path(), Path::new("/var/cache/deb-get")] {
        debs.extend(fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()));
    }
    let file = debs.into_iter().find(|p| p.extension().is_some_and(|x| x == "deb") && field(p, "Package") == pkg);
    let ok = file.is_some_and(|f| {
        let f_arg = f.display().to_string();
        let blocked = !harmless(&["install", &f_arg]) && !unfulfilled(&needs(&f)).is_empty();
        blocked && install(&f, &[]) == 0
    });
    let _ = fs::remove_dir_all(&dir);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_lists() {
        assert!(is_library("libssl4 (>= 4.0) | libssl3") && is_library("libc6 (>= 2.43)"));
        assert!(!is_library("python3 (>= 3.14)") && !is_library("libfoo-dev") && !is_library("libssl4 | openssl"));
        let list = "libc6 (>= 2.43), libssl4 (>= 4.0), zlib1g, libicu78 | libicu77";
        let drop = ["libc6 (>= 2.43)".to_string(), "libssl4 (>= 4.0)".into(), "libicu78 | libicu77".into()];
        assert_eq!(without(list, &drop, &|n| n == "libc6"), "libc6, zlib1g");
        assert_eq!(without("libssl4", &["libssl4".to_string()], &|_| false), "");
    }

    #[test]
    fn control_fields() {
        let c = "Package: x\nPre-Depends: a\nDepends: b,\n c\nDescription: d\n more\n";
        let f = [("Pre-Depends", String::new()), ("Depends", "libc6".to_string())];
        assert_eq!(set_fields(c, &f), "Package: x\nDepends: libc6\nDescription: d\n more\n");
    }
}
