//! One small file per boot in /var/lib/zyvon/qr: when it was, how it went,
//! and its errors and warnings. Normal users cannot read the system journal,
//! and the journal forgets old boots; these files stay for `KEEP` boots.

use crate::log::{Head, Line, Log};
use std::fs;
use std::path::{Path, PathBuf};

const DIR: &str = "/var/lib/zyvon/qr";
const KEEP: usize = 100;

/// Where the records are (the tests have their own place).
pub fn dir() -> PathBuf {
    std::env::var_os("ZYVON_QR_DIR").map_or_else(|| DIR.into(), PathBuf::from)
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum State {
    /// Began, and nothing after that: still starting, or it never finished.
    #[default]
    Started,
    /// The login was there.
    Ok,
    /// The recovery screen came instead.
    Bad,
}

#[derive(Clone, Default)]
pub struct Record {
    pub id: String,
    /// Unix time.
    pub started: u64,
    pub state: State,
    pub version: String,
    pub kernel: String,
    /// Seconds from the kernel's start to the login.
    pub login: Option<f64>,
    pub problems: Vec<String>,
    pub log: Log,
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

fn unesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            },
            _ => out.push(c),
        }
    }
    out
}

impl Record {
    pub fn to_text(&self) -> String {
        let state = match self.state {
            State::Started => "started",
            State::Ok => "ok",
            State::Bad => "bad",
        };
        let mut t = format!(
            "zyvon-qr 1\nid={}\nstarted={}\nstate={state}\nversion={}\nkernel={}\n",
            self.id,
            self.started,
            esc(&self.version),
            esc(&self.kernel)
        );
        if let Some(s) = self.login {
            t += &format!("login={s:.1}\n");
        }
        for p in &self.problems {
            t += &format!("problem={}\n", esc(p));
        }
        if self.log.more > 0 {
            t += &format!("more={}\n", self.log.more);
        }
        for l in self.log.lines.iter().chain(&self.log.notes) {
            // One message can be a whole stack trace; 4000 characters of it do.
            let text: String = l.text.chars().take(4000).collect();
            t += &format!("line={}\t{}\t{:.3}\t{}\t{}\n", l.prio, l.count, l.at, esc(&l.source), esc(&text));
        }
        t
    }

    pub fn parse(text: &str) -> Option<Record> {
        let mut it = text.lines();
        if it.next()? != "zyvon-qr 1" {
            return None;
        }
        let mut r = Record::default();
        let mut lines = Vec::new();
        let mut more = 0;
        for l in it {
            let Some((k, v)) = l.split_once('=') else { continue };
            match k {
                "id" => r.id = v.to_string(),
                "started" => r.started = v.parse().unwrap_or(0),
                "state" => {
                    r.state = match v {
                        "ok" => State::Ok,
                        "bad" => State::Bad,
                        _ => State::Started,
                    }
                }
                "version" => r.version = unesc(v),
                "kernel" => r.kernel = unesc(v),
                "login" => r.login = v.parse().ok(),
                "problem" => r.problems.push(unesc(v)),
                "more" => more = v.parse().unwrap_or(0),
                "line" => {
                    let f: Vec<&str> = v.splitn(5, '\t').collect();
                    if f.len() == 5 {
                        lines.push(Line {
                            prio: f[0].parse().unwrap_or(4),
                            count: f[1].parse().unwrap_or(1),
                            at: f[2].parse().unwrap_or(0.0),
                            source: unesc(f[3]),
                            text: unesc(f[4]),
                        });
                    }
                }
                _ => {}
            }
        }
        r.log = Log::from_lines(lines, more);
        (r.id.len() == 32).then_some(r)
    }

    pub fn head(&self) -> Head {
        Head {
            version: self.version.clone(),
            kernel: self.kernel.clone(),
            id: self.id.clone(),
            started: self.started,
            open: false,
            problems: self.problems.clone(),
        }
    }

    /// Write it (root, once / is writable). Readable for administrators:
    /// group sudo, like everything else they may see.
    pub fn save(&self) -> std::io::Result<()> {
        self.save_in(&dir())
    }

    pub fn save_in(&self, dir: &Path) -> std::io::Result<()> {
        if !dir.is_dir() {
            fs::create_dir_all(dir)?;
        }
        let gid = crate::sys::group_id("sudo");
        share(dir, 0o750, gid);
        let path = dir.join(&self.id);
        crate::sys::write_atomic(&path, &self.to_text(), 0o600)?;
        share(&path, 0o640, gid);
        Ok(())
    }
}

fn share(path: &Path, mode: u32, gid: Option<u32>) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(g) = gid {
        let _ = std::os::unix::fs::chown(path, None, Some(g));
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

/// Files of `dir` that are records, by name (the boot ID).
fn files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    Ok(fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.len() == 32 && n.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        .collect())
}

/// All boots, newest first.
pub fn all_in(dir: &Path) -> std::io::Result<Vec<Record>> {
    let mut v: Vec<Record> =
        files(dir)?.iter().filter_map(|p| Record::parse(&String::from_utf8_lossy(&fs::read(p).ok()?))).collect();
    v.sort_by(|a, b| b.started.cmp(&a.started).then(a.id.cmp(&b.id)));
    Ok(v)
}

pub fn all() -> std::io::Result<Vec<Record>> {
    all_in(&dir())
}

/// Forget the oldest boots beyond `KEEP`.
pub fn prune() {
    if let Ok(v) = all() {
        for r in v.iter().skip(KEEP) {
            let _ = fs::remove_file(dir().join(&r.id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: char, started: u64) -> Record {
        let mut log = Log::default();
        log.add(1_500_000, 3, "cups.service", "line one\n\tline \\two");
        log.add(1_600_000, 4, "foo.service", "a=b\tc");
        log.add(1_700_000, 4, "foo.service", "a=b\tc");
        log.add(1_800_000, 4, "kernel", "a driver's greeting");
        Record {
            id: id.to_string().repeat(32),
            started,
            state: State::Ok,
            version: "1.46.0 Fun".into(),
            kernel: "7.3.8".into(),
            login: Some(14.94),
            problems: vec!["the disk\nis full".into()],
            log,
        }
    }

    #[test]
    fn a_record_reads_back_as_it_was() {
        let r = sample('a', 1_767_000_000);
        let b = Record::parse(&r.to_text()).unwrap();
        assert_eq!((b.id.as_str(), b.started, b.state), (r.id.as_str(), r.started, State::Ok));
        assert_eq!(b.login, Some(14.9));
        assert_eq!(b.problems, r.problems);
        assert_eq!(b.log.lines, r.log.lines);
        assert_eq!(b.log.lines[1].count, 2);
        assert_eq!((b.log.notes.len(), &b.log.notes), (1, &r.log.notes));
    }

    #[test]
    fn damaged_files_are_no_records() {
        assert!(Record::parse("").is_none());
        assert!(Record::parse("zyvon-qr 1\nid=ab\n").is_none());
        let half = &sample('b', 5).to_text()[..70];
        assert!(Record::parse(half).is_some()); // cut off after the ID: what is there counts
    }

    #[test]
    fn newest_first_and_only_records() {
        let dir = std::env::temp_dir().join(format!("zyvon-qr-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (c, t) in [('a', 10), ('b', 30), ('c', 20)] {
            sample(c, t).save_in(&dir).unwrap();
        }
        fs::write(dir.join("notes"), "x").unwrap();
        let ids: Vec<char> = all_in(&dir).unwrap().iter().map(|r| r.id.chars().next().unwrap()).collect();
        assert_eq!(ids, ['b', 'c', 'a']);
        fs::remove_dir_all(&dir).unwrap();
    }
}
