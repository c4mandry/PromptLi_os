//! What the user asks for after the boot: the code, the messages as text,
//! the whole log in files, the list of boots.

use crate::log::{Log, WARNING, plural, short_id};
use crate::record::{self, Record, State};
use crate::source::{Export, FIELDS};
use crate::{sys, term};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The errors and warnings of a boot from the journal, wherever it keeps
/// them, up to `until` seconds after the kernel started. (For root: others
/// see only their own programs there.)
pub fn read_journal(id: &str, until: f64, log: &mut Log) {
    let child = sys::command("journalctl")
        .args(["--no-pager", "--quiet", "-p", "warning", "-o", "export", FIELDS])
        .arg(format!("_BOOT_ID={id}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return };
    let mut parser = Export::default();
    if let Some(mut out) = child.stdout.take() {
        let mut buf = vec![0u8; 64 << 10];
        while let Ok(n) = out.read(&mut buf) {
            let got = if n == 0 { parser.finish() } else { parser.feed(&buf[..n]) };
            for m in got.into_iter().filter(|m| m.prio <= WARNING && m.at_us as f64 / 1e6 <= until) {
                log.add(m.at_us, m.prio, &m.source, &m.text);
            }
            if n == 0 {
                break;
            }
        }
    }
    let _ = child.wait();
}

/// A boot the journal knows: its ID, and the Unix times of the first and
/// the last message.
#[derive(Debug, PartialEq)]
struct Known {
    id: String,
    first: u64,
    last: u64,
}

fn parse_boots(json: &str) -> Vec<Known> {
    // [{"index":-1,"boot_id":"…","first_entry":1790000000500000,"last_entry":…},…]
    let time = |o: &str, key: &str| -> u64 {
        let digits: String = o.split(key).nth(1).unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().unwrap_or(0) / 1_000_000
    };
    json.split('{')
        .filter_map(|o| {
            let id = o.split("\"boot_id\":\"").nth(1)?.split('"').next()?.to_string();
            (id.len() == 32).then(|| Known { id, first: time(o, "\"first_entry\":"), last: time(o, "\"last_entry\":") })
        })
        .collect()
}

/// Seconds from the kernel's start to systemd's "Startup finished", which
/// stands in the journal of every boot that came up.
fn finished(id: &str) -> Option<f64> {
    let args = ["--no-pager", "--quiet", "-n", "1", "-o", "export", "--output-fields=MESSAGE"];
    let mut c = sys::command("journalctl");
    c.args(args).arg(format!("_BOOT_ID={id}")).arg("MESSAGE_ID=b07a249cd024414a82dd00cd181378ff");
    let out = c.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let us: f64 = text.lines().find_map(|l| l.strip_prefix("__MONOTONIC_TIMESTAMP="))?.parse().ok()?;
    Some(us / 1e6)
}

/// Records for boots from before this program was there (run once, by the
/// update).
pub fn import() -> i32 {
    let have: Vec<String> = record::all().unwrap_or_default().into_iter().map(|r| r.id).collect();
    let this = sys::boot_id();
    let json = sys::output("journalctl", &["--list-boots", "-o", "json", "--no-pager", "--quiet"]).unwrap_or_default();
    let boots = parse_boots(&json);
    let newest = boots.len().saturating_sub(60);
    for k in boots.into_iter().skip(newest).filter(|k| !have.contains(&k.id)) {
        let up = finished(&k.id);
        // Of a long day only the start belongs to the boot.
        let until = up.map_or(300.0, |s| s + 60.0);
        let mut log = Log::default();
        read_journal(&k.id, until, &mut log);
        let mine = k.id == this;
        // The journal may have dropped its oldest part: ten minutes of
        // messages are a boot that came up as well.
        let ok = up.is_some() || k.last > k.first + 600 || mine;
        let r = Record {
            started: if mine { sys::now().saturating_sub(sys::uptime() as u64) } else { k.first },
            state: if ok { State::Ok } else { State::Started },
            version: if mine { sys::os_version() } else { String::new() },
            kernel: if mine { sys::kernel() } else { String::new() },
            id: k.id,
            log,
            ..Record::default()
        };
        if let Err(e) = r.save_in(&record::dir()) {
            eprintln!("zyvon-qr: cannot write {}: {e}", record::dir().display());
            return 1;
        }
    }
    record::prune();
    0
}

/// All boots, this one first, then the newest.
fn boots() -> Result<Vec<Record>, String> {
    let mut v = match record::all() {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err("only administrators (group sudo) can read what happened during a boot".into());
        }
        Err(_) => Vec::new(),
    };
    let this = sys::boot_id();
    if let Some(i) = v.iter().position(|r| r.id == this) {
        let r = v.remove(i);
        v.insert(0, r);
    }
    if v.is_empty() {
        return Err("no boot has been recorded yet: restart the PC once".into());
    }
    Ok(v)
}

/// The boot with this ID, or the only one whose ID begins like that.
fn find(v: Vec<Record>, id: &str) -> Result<Record, String> {
    let id = id.to_lowercase().replace('-', "");
    let mut hits: Vec<Record> = v.into_iter().filter(|r| !id.is_empty() && r.id.starts_with(&id)).collect();
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => Err(format!("there is no boot \"{id}\": zyvon-qr -l lists them")),
        _ => Err(format!("{} begin with \"{id}\": write more of the ID", plural(hits.len(), "boot"))),
    }
}

/// The boot the user means: the latest, or the one with `id`.
pub fn boot(id: Option<&str>) -> Result<Record, String> {
    let mut v = boots()?;
    match id {
        Some(id) => find(v, id),
        None => Ok(v.remove(0)),
    }
}

fn state(r: &Record) -> String {
    let this = r.id == sys::boot_id();
    match (r.state, r.login) {
        (State::Started, _) if this => "starting".into(),
        (State::Started, _) => "not finished".into(),
        (State::Bad, _) => "failed".into(),
        (State::Ok, Some(s)) => format!("{s:.1} s"),
        (State::Ok, None) => "yes".into(),
    }
}

/// `zyvon-qr -l [N]`
pub fn list(n: Option<usize>) -> Result<(), String> {
    let v = boots()?;
    let this = sys::boot_id();
    let mut out = format!("{:<10} {:<18} {:>12} {:>7} {:>9}\n", "boot ID", "started", "login after", "errors", "warnings");
    for r in v.iter().take(n.unwrap_or(usize::MAX)) {
        out += &format!(
            "{:<10} {:<18} {:>12} {:>7} {:>9}{}\n",
            short_id(&r.id),
            sys::date(r.started),
            state(r),
            r.log.errors(),
            r.log.warnings(),
            if r.id == this { "  this boot" } else { "" }
        );
    }
    let _ = std::io::stdout().write_all(out.as_bytes());
    Ok(())
}

fn summary(r: &Record) -> String {
    let mut t = format!("boot {}, {}: {}", short_id(&r.id), sys::date(r.started), r.log.counts(false));
    t.truncate(t.trim_end_matches('.').len());
    t
}

/// The code (`-t`, `-o ID`).
pub fn code(r: &Record) -> Result<(), String> {
    let head = r.head();
    term::show(&|max| r.log.qr_text(&head, max), &summary(r)).map_err(|e| e.to_string())
}

/// `-y`
pub fn text(r: &Record) -> String {
    let mut t = String::new();
    let mut facts = vec![format!("boot {}", short_id(&r.id)), sys::date(r.started)];
    if !r.version.is_empty() {
        facts.push(format!("zyvon OS {}", r.version));
    }
    if !r.kernel.is_empty() {
        facts.push(format!("Linux {}", r.kernel));
    }
    t += &facts.join(", ");
    t.push('\n');
    match (r.state, r.login) {
        (State::Ok, Some(s)) => t += &format!("login after {s:.1} s\n"),
        (State::Started, _) if r.id != sys::boot_id() => t += "this boot did not finish\n",
        (State::Bad, _) => t += "this boot did not work\n",
        _ => {}
    }
    for p in &r.problems {
        t += &format!("- {p}\n");
    }
    t += &r.log.counts(false);
    t.push('\n');
    t += &r.log.full_text();
    t
}

/// `-Y`: everything the PC logged during that boot, in files of the user's.
/// Returns the directory.
pub fn write_files(r: &Record) -> Result<PathBuf, String> {
    let err = |e: std::io::Error| e.to_string();
    // Only root reads the whole journal, and only the user writes into
    // their home: sudo runs the one, this program does the other.
    let mut reader = if sys::is_root() {
        let mut c = sys::command("journalctl");
        c.args(journal_args(&r.id));
        c
    } else {
        let mut c = sys::command("sudo");
        c.args(["-p", "Password of %p to read the whole log: ", "--", "/usr/local/bin/zyvon-qr", "journal", &r.id]);
        c
    };
    let mut child = reader.stdout(Stdio::piped()).spawn().map_err(err)?;
    let mut pipe = child.stdout.take().ok_or("no output from the journal")?;
    // Wait for the first piece before anything is created: no empty
    // directory when the password is wrong.
    let mut first = vec![0u8; 64 << 10];
    let n = pipe.read(&mut first).unwrap_or(0);
    if n == 0 && !child.wait().is_ok_and(|s| s.success()) {
        return Err("the whole log can only be read by an administrator".into());
    }

    let home = user_home()?;
    let dir = home.join("zyvon-boot-logs").join(format!("{}_{}", sys::date_file(r.started), short_id(&r.id)));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(dir.join("errors-and-warnings.txt"), text(r)).map_err(err)?;
    let whole = dir.join("whole-log.txt");
    if n > 0 {
        let mut f = std::fs::File::create(&whole).map_err(err)?;
        f.write_all(&first[..n]).map_err(err)?;
        std::io::copy(&mut pipe, &mut f).map_err(err)?;
    } else {
        eprintln!("zyvon-qr: the PC no longer keeps the whole log of that boot, only its errors and warnings");
    }
    let _ = child.wait();
    Ok(dir)
}

fn journal_args(id: &str) -> Vec<String> {
    ["--no-pager", "--quiet", "-o", "short-precise"].iter().map(|s| s.to_string()).chain([format!("_BOOT_ID={id}")]).collect()
}

/// The part of `-Y` that sudo runs: print the journal of one boot.
pub fn journal(id: &str) -> i32 {
    if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return 2;
    }
    let args = journal_args(id);
    sys::command("journalctl").args(&args).status().ok().and_then(|s| s.code()).unwrap_or(1)
}

/// The home of who asked. Under sudo that is not root: become that user
/// first, so root never writes in a home (it would follow any link there).
fn user_home() -> Result<PathBuf, String> {
    let uid = std::env::var("SUDO_UID").ok().and_then(|u| u.parse::<u32>().ok()).filter(|&u| u != 0);
    if let (true, Some(uid)) = (sys::is_root(), uid) {
        let (_, gid, home) = sys::account(uid).ok_or("the account that ran sudo is not in /etc/passwd")?;
        let ok = unsafe {
            libc::setgroups(0, std::ptr::null()) == 0 && libc::setgid(gid) == 0 && libc::setuid(uid) == 0
        };
        return if ok { Ok(home.into()) } else { Err("cannot write as that user".into()) };
    }
    let home = std::env::var("HOME").unwrap_or_default();
    if Path::new(&home).is_dir() { Ok(home.into()) } else { Err("there is no home directory to write to".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str) -> Record {
        Record { id: format!("{id:0<32}"), ..Record::default() }
    }

    #[test]
    fn journalctls_list_of_boots() {
        let j = r#"[{"index":-1,"boot_id":"11111111aaaa4bbb8ccc111111111111","first_entry":1790000000500000,"last_entry":1790000100500000},{"index":0,"boot_id":"22222222aaaa4bbb8ccc222222222222","first_entry":1790000200500000,"last_entry":1790000300500000}]"#;
        let b = parse_boots(j);
        assert_eq!(b.len(), 2);
        let first = Known { id: "11111111aaaa4bbb8ccc111111111111".into(), first: 1_790_000_000, last: 1_790_000_100 };
        assert_eq!(b[0], first);
        assert!(parse_boots("").is_empty() && parse_boots("[]").is_empty());
    }

    #[test]
    fn a_boot_by_the_beginning_of_its_id() {
        let v = || vec![rec("3f9c21d8"), rec("3f011111"), rec("06aabbcc")];
        assert_eq!(find(v(), "06").unwrap().id, rec("06aabbcc").id);
        assert_eq!(find(v(), "3F9C21D8").unwrap().id, rec("3f9c21d8").id);
        assert!(find(v(), "3f").err().unwrap().contains("2 boots"));
        assert!(find(v(), "ff").is_err());
        assert!(find(v(), "").is_err());
    }
}
