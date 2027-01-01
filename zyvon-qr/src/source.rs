//! Where the messages come from: the kernel's buffer (/dev/kmsg), which is
//! there from the first moment, and the journal for everything else.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;

/// One message as it was logged.
#[derive(Debug, PartialEq, Clone)]
pub struct Message {
    pub at_us: u64,
    pub prio: u8,
    pub source: String,
    pub text: String,
    /// It came through the kernel's buffer.
    pub kernel: bool,
}

// ── /dev/kmsg ─────────────────────────────────────────────────────

pub struct Kmsg {
    file: File,
}

impl Kmsg {
    pub fn open() -> Option<Kmsg> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/kmsg")
            .ok()?;
        Some(Kmsg { file })
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    /// Everything that came since the last call.
    pub fn read_new(&mut self) -> Vec<Message> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend(parse_kmsg(&String::from_utf8_lossy(&buf[..n]))),
                // EPIPE: the buffer went round and messages were lost; go on
                // with the next one that is there.
                Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break, // EAGAIN: nothing more
            }
        }
        out
    }
}

/// "6,339,5140900,-;text" + lines of " KEY=value" for one record.
fn parse_kmsg(rec: &str) -> Option<Message> {
    let (head, body) = rec.split_once(';')?;
    let mut f = head.split(',');
    let num: u32 = f.next()?.parse().ok()?;
    let _seq = f.next()?;
    let at_us: u64 = f.next()?.parse().ok()?;
    let text = body.lines().next().unwrap_or("");
    let text = unescape_kmsg(text);
    let facility = num >> 3;
    // Facility 0 is the kernel itself. The others were written by programs
    // before the journal ran: "systemd[1]: Failed to start x."
    let (source, text) = if facility == 0 { ("kernel".to_string(), text) } else { split_tag(&text) };
    Some(Message { at_us, prio: (num & 7) as u8, source, text, kernel: true })
}

/// The kernel writes unusual bytes as \x0a.
fn unescape_kmsg(s: &str) -> String {
    if !s.contains("\\x") {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'\\' && b.get(i + 1) == Some(&b'x'))
            .then(|| s.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok()))
            .flatten();
        match hex {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "systemd[1]: text" → ("systemd", "text")
fn split_tag(s: &str) -> (String, String) {
    if let Some((tag, text)) = s.split_once(": ") {
        let name = tag.split('[').next().unwrap_or("");
        if !name.is_empty() && name.len() < 40 && !name.contains(' ') {
            return (name.to_string(), text.to_string());
        }
    }
    ("".into(), s.to_string())
}

// ── The journal ───────────────────────────────────────────────────

/// The fields asked for (journalctl --output-fields).
pub const FIELDS: &str = "--output-fields=MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_COMM,_UID,_AUDIT_LOGINUID,_SYSTEMD_UNIT,\
                          _TRANSPORT,_SOURCE_MONOTONIC_TIMESTAMP";

/// Reads `journalctl -o export` as it arrives, in pieces of any size.
#[derive(Default)]
pub struct Export {
    buf: Vec<u8>,
    fields: HashMap<String, Vec<u8>>,
}

impl Export {
    pub fn feed(&mut self, data: &[u8]) -> Vec<Message> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut pos = 0;
        while let Some(nl) = self.buf[pos..].iter().position(|&c| c == b'\n') {
            let line = &self.buf[pos..pos + nl];
            let after = pos + nl + 1;
            if line.is_empty() {
                // A blank line ends an entry.
                out.extend(entry(&std::mem::take(&mut self.fields)));
                pos = after;
            } else if let Some(eq) = line.iter().position(|&c| c == b'=') {
                let name = String::from_utf8_lossy(&line[..eq]).into_owned();
                self.fields.insert(name, line[eq + 1..].to_vec());
                pos = after;
            } else {
                // NAME, 8 bytes of length, the data, newline
                let Some(len) = self.buf.get(after..after + 8) else { break };
                let len = u64::from_le_bytes(len.try_into().unwrap()) as usize;
                let start = after + 8;
                if len > 16 << 20 {
                    // Not the export format: do not wait for 16 MB.
                    pos = after;
                    continue;
                }
                if self.buf.len() < start + len + 1 {
                    break;
                }
                let name = String::from_utf8_lossy(line).into_owned();
                self.fields.insert(name, self.buf[start..start + len].to_vec());
                pos = start + len + 1;
            }
        }
        self.buf.drain(..pos);
        out
    }

    /// The end of the output: the last entry has no blank line after it.
    pub fn finish(&mut self) -> Vec<Message> {
        let mut out = self.feed(b"\n");
        out.extend(entry(&std::mem::take(&mut self.fields)));
        out
    }
}

fn entry(f: &HashMap<String, Vec<u8>>) -> Option<Message> {
    let get = |k: &str| f.get(k).map(|v| String::from_utf8_lossy(v).into_owned());
    let text = get("MESSAGE")?;
    // The boot is what the system does. What a user's own programs say
    // (_UID 1000 and up), or something started in a login session (sudo,
    // cron; a login screen has a session, too), is not part of it.
    let uid: Option<u32> = get("_UID").and_then(|u| u.parse().ok());
    let unit = get("_SYSTEMD_UNIT").unwrap_or_default();
    let ident = get("SYSLOG_IDENTIFIER").or_else(|| get("_COMM")).unwrap_or_default();
    let session = unit.starts_with("user@") || unit.starts_with("session-") && unit.ends_with(".scope");
    // sshd-session, sshd-auth: what somebody at the other end of a connection
    // does wrong. (The server itself is called sshd.)
    let session = session || ident.starts_with("sshd-");
    if session || uid.is_some_and(|u| (1000..65534).contains(&u)) || get("_AUDIT_LOGINUID").is_some() {
        return None;
    }
    let kernel = get("_TRANSPORT").as_deref() == Some("kernel");
    let source = match (ident.as_str(), unit.as_str()) {
        ("kernel" | "systemd", _) => ident,
        (_, u) if u.ends_with(".service") && u != "init.scope" => unit,
        _ => ident,
    };
    let at = get("_SOURCE_MONOTONIC_TIMESTAMP").filter(|_| kernel).or_else(|| get("__MONOTONIC_TIMESTAMP"));
    Some(Message {
        at_us: at.and_then(|t| t.parse().ok()).unwrap_or(0),
        prio: get("PRIORITY").and_then(|p| p.parse().ok()).unwrap_or(6),
        source,
        text,
        kernel,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_records() {
        let m = parse_kmsg("3,812,1234567,-;ata1.00: failed command\\x3a READ\n SUBSYSTEM=ata\n DEVICE=+ata:1\n").unwrap();
        assert_eq!(m.text, "ata1.00: failed command: READ");
        assert_eq!((m.prio, m.at_us, m.source.as_str()), (3, 1_234_567, "kernel"));
        // facility 3 (daemon) << 3 | 4
        let m = parse_kmsg("28,900,2000000,-;systemd[1]: Failed to start foo.service - Foo.").unwrap();
        assert_eq!((m.source.as_str(), m.text.as_str(), m.prio), ("systemd", "Failed to start foo.service - Foo.", 4));
        assert_eq!(parse_kmsg("nonsense"), None);
    }

    const EXPORT: &[u8] = b"__CURSOR=s=1;i=2\n__REALTIME_TIMESTAMP=1\n__MONOTONIC_TIMESTAMP=5000000\n_BOOT_ID=ab\n\
        PRIORITY=3\n_UID=0\nSYSLOG_IDENTIFIER=cupsd\n_SYSTEMD_UNIT=cups.service\nMESSAGE=No printer\n\n\
        __MONOTONIC_TIMESTAMP=6000000\nPRIORITY=4\n_UID=0\nSYSLOG_IDENTIFIER=x\nMESSAGE\n\
        \x0a\0\0\0\0\0\0\0two\n\nlines\n\n\
        __MONOTONIC_TIMESTAMP=7\nPRIORITY=3\n_UID=1000\nMESSAGE=the user's own\n\n\
        __MONOTONIC_TIMESTAMP=8\nPRIORITY=1\n_UID=0\n_AUDIT_LOGINUID=1000\nSYSLOG_IDENTIFIER=sudo\nMESSAGE=wrong password\n\n\
        __MONOTONIC_TIMESTAMP=8\nPRIORITY=3\n_UID=110\n_SYSTEMD_UNIT=session-c1.scope\nMESSAGE=the login screen\n\n\
        __MONOTONIC_TIMESTAMP=8\nPRIORITY=2\n_UID=0\nSYSLOG_IDENTIFIER=sshd-session\n_SYSTEMD_UNIT=ssh.service\nMESSAGE=fatal\n\n\
        __MONOTONIC_TIMESTAMP=9000000\n_SOURCE_MONOTONIC_TIMESTAMP=8000000\n_TRANSPORT=kernel\nPRIORITY=4\n\
        SYSLOG_IDENTIFIER=kernel\nMESSAGE=ACPI: odd\n";

    #[test]
    fn journal_export_in_pieces_of_any_size() {
        for size in [1, 2, 3, 7, 64, 100_000] {
            let mut x = Export::default();
            let mut got = Vec::new();
            for c in EXPORT.chunks(size) {
                got.extend(x.feed(c));
            }
            got.extend(x.finish());
            assert_eq!(got.len(), 3, "size {size}: {got:?}");
            assert_eq!((got[0].source.as_str(), got[0].at_us), ("cups.service", 5_000_000));
            assert_eq!(got[1].text, "two\n\nlines");
            assert_eq!((got[2].kernel, got[2].at_us), (true, 8_000_000));
        }
    }
}
