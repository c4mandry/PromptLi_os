//! zyvon-qr — what went wrong during a boot, as a QR code.
//!
//! The code is on the screen while zyvon OS starts, and afterwards this
//! command shows it again. It holds the errors and warnings as plain text:
//! a phone reads them without internet.

mod ahead;
mod boot;
mod disk;
mod fb;
mod health;
mod list;
mod log;
mod notes;
mod picture;
mod qr;
mod record;
mod recovery;
mod source;
mod sys;
mod term;
mod ui;
mod vga;

use std::process::exit;

const HELP: &str = "\
zyvon-qr: the errors and warnings of a boot, as a QR code or as text

  zyvon-qr -t          the QR code of the latest boot (a phone reads it
                       without internet)
  zyvon-qr -t -y       its errors and warnings as text
  zyvon-qr -t -Y       write the whole log of that boot to files, and print
                       the directory they are in
  zyvon-qr -l          list the boots, with date and boot ID
  zyvon-qr -l 5        only the newest 5
  zyvon-qr -o ID       the QR code of the boot with that ID, also with -y
                       and -Y (the first characters of the ID are enough)

What every healthy PC logs as an error (mistakes in its firmware, drivers that
introduce themselves) does not count; -y lists it last, as notes.
The same code is on the screen while the PC starts. To see the log there
instead: sudo zyvon-boot-tune screen off
On an iPhone tap the small yellow QR button and then Copy, and paste it into a
note: a tap on the text itself searches the web for it.
";

#[derive(Debug, PartialEq, Default)]
struct Options {
    latest: bool,
    id: Option<String>,
    list: bool,
    count: Option<usize>,
    text: bool,
    files: bool,
    help: bool,
    version: bool,
}

/// Short options, alone or together (-ty), values attached or after it.
fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" => o.help = true,
            "--version" => o.version = true,
            s if s.starts_with('-') && s.len() > 1 && !s.starts_with("--") => {
                let mut rest = &s[1..];
                while let Some(c) = rest.chars().next() {
                    rest = &rest[c.len_utf8()..];
                    match c {
                        't' => o.latest = true,
                        'y' => o.text = true,
                        'Y' => o.files = true,
                        'h' => o.help = true,
                        'V' => o.version = true,
                        'l' => {
                            o.list = true;
                            let next = if !rest.is_empty() {
                                Some(std::mem::take(&mut rest).to_string())
                            } else {
                                it.next_if(|n| !n.starts_with('-')).cloned()
                            };
                            if let Some(n) = next {
                                let n = n.parse().ok().filter(|&n| n > 0);
                                o.count = Some(n.ok_or("-l takes a number: zyvon-qr -l 5")?);
                            }
                        }
                        'o' => {
                            let v = if !rest.is_empty() {
                                Some(std::mem::take(&mut rest).to_string())
                            } else {
                                it.next().cloned()
                            };
                            o.id = Some(v.ok_or("-o takes a boot ID from zyvon-qr -l")?);
                        }
                        c => return Err(format!("there is no option -{c}: zyvon-qr -h")),
                    }
                }
            }
            s => return Err(format!("what is \"{s}\"? zyvon-qr -h lists the options")),
        }
    }
    Ok(o)
}

fn user(args: &[String]) -> Result<i32, String> {
    let o = parse(args)?;
    if o.version {
        println!("zyvon-qr {}", env!("CARGO_PKG_VERSION"));
    } else if o.help || o == Options::default() {
        print!("{HELP}");
    } else if o.list {
        list::list(o.count)?;
    } else {
        let r = list::boot(o.id.as_deref())?;
        if o.files {
            println!("{}", list::write_files(&r)?.display());
        } else if o.text {
            print!("{}", list::text(&r));
        } else {
            list::code(&r)?;
        }
    }
    Ok(0)
}

/// Used by the system itself: units, the initramfs, the update.
fn system(args: &[String]) -> Option<i32> {
    use recovery::Mode;
    let words: Vec<String> = args.get(2..).unwrap_or_default().iter().filter(|w| !w.is_empty()).cloned().collect();
    Some(match (args.first()?.as_str(), args.get(1).map(String::as_str)) {
        ("early", _) => boot::early(),
        ("text", what) => boot::text(what == Some("all")),
        ("stopped", _) => boot::stopped(),
        ("boot", _) => boot::run(),
        ("gate", _) => recovery::gate(),
        ("recovery", Some("later")) => recovery::run(Mode::Later, &[]),
        ("recovery", Some("emergency")) => recovery::run(Mode::Emergency, &words),
        ("recovery", Some("initramfs")) => recovery::run(Mode::Initramfs, &words),
        ("import", _) => list::import(),
        ("journal", Some(id)) => list::journal(id),
        ("ahead", Some(root)) => ahead::run(root),
        ("wait-disk", _) => disk::wait(),
        ("wait-udev-end", _) => disk::wait_for_udevs_end(),
        _ => return None,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `zyvon-qr -t | head` ends quietly
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    if let Some(code) = system(&args) {
        exit(code);
    }
    match user(&args) {
        Ok(code) => exit(code),
        Err(e) => {
            eprintln!("zyvon-qr: {e}");
            exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Options, String> {
        parse(&s.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn options_as_the_help_says() {
        assert_eq!(p("-t").unwrap(), Options { latest: true, ..Options::default() });
        for s in ["-t -y", "-ty", "-y -t"] {
            assert_eq!(p(s).unwrap(), Options { latest: true, text: true, ..Options::default() }, "{s}");
        }
        assert!(p("-t -Y").unwrap().files);
        assert_eq!(p("-l").unwrap(), Options { list: true, ..Options::default() });
        for s in ["-l 5", "-l5"] {
            assert_eq!(p(s).unwrap(), Options { list: true, count: Some(5), ..Options::default() }, "{s}");
        }
        assert_eq!(p("-o 3f9c -y").unwrap(), Options { id: Some("3f9c".into()), text: true, ..Options::default() });
        assert!(p("-l x").is_err() && p("-l 0").is_err() && p("-o").is_err() && p("-z").is_err() && p("t").is_err());
    }
}
