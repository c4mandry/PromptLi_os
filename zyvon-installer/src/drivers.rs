//! The Drivers and Internet steps: what this computer has (zyvon-driver
//! finds it), what is on the install medium for it and what is downloaded.

use crate::install::DRIVER_GROUPS;
use crate::proc::{resolve_cmd, run, run_capture_combined};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

const TOOL: &str = "/usr/local/bin/zyvon-driver";
const WIFI_TOOL: &str = "/usr/local/bin/zyvon-wifi";

/// Names --drivers accepts besides the groups on the medium: everything
/// zyvon-driver may find missing.
pub const DOWNLOADS: &[&str] = &[
    "nvidia", "video", "opengl", "firmware", "broadcom", "printer", "vm", "thunderbolt", "processor",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// On the install medium; removed from the new system when not chosen.
    Medium,
    /// From the internet, megabytes when known.
    Download(Option<u32>),
}

/// One line of the Drivers step.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// The name in Config::drivers (and for zyvon-driver install).
    pub key: String,
    pub label: String,
    /// The device it is for.
    pub detail: String,
    pub source: Source,
    /// Chosen unless the user says otherwise.
    pub default_on: bool,
}

impl Choice {
    /// What it is good for, in one line.
    pub fn about(&self) -> &'static str {
        match self.key.as_str() {
            "nvidia" => "NVIDIA's own driver: full speed. Without it the open one works, slowly.",
            "nvidia32" | "opengl" => "3D for desktops and games.",
            "video" => "Plays video with the graphics chip instead of the processor.",
            "firmware" => "Files that devices in this computer need to start.",
            "wifi" | "broadcom" => "To join Wi-Fi networks (zyvon-wifi).",
            "bluetooth" => "Headphones, keyboards, mice and phones.",
            "audio" | "sound" => "Sound from programs (PipeWire).",
            "printer" => "Printing (CUPS).",
            "vm" => "Clean shutdown and more from the host of this virtual machine.",
            "thunderbolt" => "Docks and other Thunderbolt devices.",
            "processor" => "The processor maker's fixes, loaded at every start.",
            _ => "",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub choices: Vec<Choice>,
    /// Devices that are ready as they are ("AMD Radeon Vega Series").
    pub ready: Vec<String>,
}

impl Found {
    pub fn defaults(&self) -> Vec<String> {
        self.choices.iter().filter(|c| c.default_on).map(|c| c.key.clone()).collect()
    }
    pub fn all(&self) -> Vec<String> {
        self.choices.iter().map(|c| c.key.clone()).collect()
    }
}

/// The driver groups that are in this image (none on the Server edition).
fn on_medium() -> Vec<&'static str> {
    DRIVER_GROUPS
        .iter()
        .filter(|(_, pk)| {
            let out = run_capture_combined("dpkg-query", &["-W", "-f", "${db:Status-Status}", pk[0]]);
            out.trim() == "installed"
        })
        .map(|(g, _)| *g)
        .collect()
}

/// Look at the hardware (about a second; zyvon-driver reads /sys).
pub fn find() -> Found {
    let medium = on_medium();
    let list = Command::new(TOOL).arg("list").stdin(Stdio::null()).stderr(Stdio::null()).output();
    let text = list.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    parse(&text, &medium)
}

/// zyvon-driver's name for a group on the medium.
fn tool_name(group: &str) -> &str {
    if group == "audio" { "sound" } else { group }
}

/// `text`: the lines of `zyvon-driver list` (state, item, label, detail,
/// megabytes; tab separated). `medium`: the driver groups in this image.
fn parse(text: &str, medium: &[&str]) -> Found {
    let rows: Vec<Vec<&str>> = text
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|r| r.len() >= 4)
        .collect();
    let mut found = Found::default();

    // Downloads first: the graphics driver is what matters most.
    for r in &rows {
        let (state, item, label, detail) = (r[0], r[1], r[2], r[3]);
        let on_medium = medium.iter().any(|g| tool_name(g) == item);
        if !matches!(state, "missing" | "optional") || on_medium {
            continue;
        }
        let (label, detail) = if item == "nvidia" {
            // "NVIDIA GeForce RTX 2060: NVIDIA driver 620 (now nouveau, slow)"
            let device = detail.split(": ").next().unwrap_or(detail);
            ("NVIDIA driver".to_string(), device.to_string())
        } else {
            (label.to_string(), detail.to_string())
        };
        found.choices.push(Choice {
            key: item.to_string(),
            label,
            detail,
            source: Source::Download(r.get(4).and_then(|m| m.trim().parse().ok())),
            default_on: state == "missing",
        });
    }
    for g in medium {
        let row = rows.iter().find(|r| r[1] == tool_name(g) && r[0] != "note");
        let label = match *g {
            "wifi" => "Wi-Fi",
            "bluetooth" => "Bluetooth",
            "audio" => "Sound",
            other => other,
        };
        found.choices.push(Choice {
            key: g.to_string(),
            label: label.to_string(),
            detail: row.map(|r| r[3].to_string()).unwrap_or_else(|| "not found in this computer".to_string()),
            source: Source::Medium,
            // Wi-Fi stays even without a card: a USB stick may come later,
            // and could not be used to download its own tools.
            default_on: row.is_some() || *g == "wifi",
        });
    }
    found.ready = rows
        .iter()
        .filter(|r| r[0] == "ok" && r[1] == "graphics")
        .map(|r| r[3].to_string())
        .collect();
    found
}

/// The chosen names that are downloaded, as zyvon-driver calls them.
pub fn downloads(chosen: &[String]) -> Vec<String> {
    downloads_from(chosen, &on_medium())
}

fn downloads_from(chosen: &[String], medium: &[&str]) -> Vec<String> {
    chosen
        .iter()
        .filter(|d| !medium.iter().any(|g| g == d))
        .map(|d| tool_name(d).to_string())
        .collect()
}

// ── Internet ────────────────────────────────────────────────────────

/// Can Debian's mirror be reached (at most 5 seconds)?
pub fn online() -> bool {
    Command::new(resolve_cmd("curl"))
        .args(["-s", "-o", "/dev/null", "--max-time", "5", "http://deb.debian.org/debian/dists/trixie/InRelease"])
        .status()
        .is_ok_and(|s| s.success())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub signal: u8,
    /// "open", "wpa" or "enterprise".
    pub security: String,
    pub name: String,
}

fn parse_networks(text: &str) -> Vec<Network> {
    text.lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            let signal = p.next()?.trim().parse().ok()?;
            let security = p.next()?.to_string();
            let name = p.next()?.to_string();
            (!name.is_empty()).then_some(Network { signal, security, name })
        })
        .collect()
}

/// Is there a Wi-Fi card with a driver, and the tool to use it?
pub fn has_wifi() -> bool {
    Path::new(WIFI_TOOL).exists()
        && Path::new("/usr/sbin/wpa_supplicant").exists()
        && std::fs::read_dir("/sys/class/net")
            .map(|d| d.flatten().any(|e| e.path().join("phy80211").exists()))
            .unwrap_or(false)
}

fn scan() -> Vec<Network> {
    let out = Command::new(WIFI_TOOL).args(["list", "--plain"]).stdin(Stdio::null()).output();
    out.map(|o| parse_networks(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

/// Join a network: Ok(what it said) or Err(why not).
fn join(name: &str, password: &str) -> Result<String, String> {
    let mut child = Command::new(WIFI_TOOL)
        .args(["join", name, "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(format!("{password}\n").as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let last = |b: &[u8]| {
        String::from_utf8_lossy(b).lines().last().unwrap_or("").trim_start_matches("zyvon-wifi: ").to_string()
    };
    if out.status.success() { Ok(last(&out.stdout)) } else { Err(last(&out.stderr)) }
}

/// Work done beside the screen, so it never stands still.
pub enum Event {
    Hardware(Found),
    Online(bool),
    Networks(Vec<Network>),
    Joined(Result<String, String>),
}

/// The jobs running for the installer's screen.
#[derive(Default)]
pub struct Jobs {
    running: Vec<Receiver<Event>>,
}

impl Jobs {
    fn start(&mut self, job: impl FnOnce() -> Event + Send + 'static) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
        self.running.push(rx);
    }
    pub fn look_at_hardware(&mut self) {
        self.start(|| Event::Hardware(find()));
    }
    pub fn check_online(&mut self) {
        self.start(|| Event::Online(online()));
    }
    pub fn scan(&mut self) {
        self.start(|| Event::Networks(scan()));
    }
    pub fn join(&mut self, name: String, password: String) {
        self.start(move || Event::Joined(join(&name, &password)));
    }
    /// What finished since the last call.
    pub fn finished(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        self.running.retain(|rx| match rx.try_recv() {
            Ok(e) => {
                out.push(e);
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => false,
        });
        out
    }
}

// ── Into the new system ─────────────────────────────────────────────

/// Take the Wi-Fi networks joined on the live system along.
pub fn copy_wifi(root: &Path) {
    if Path::new(WIFI_TOOL).exists() {
        let _ = run(WIFI_TOOL, &["copy", root.to_str().unwrap_or("")]);
    }
}

/// A Wi-Fi network was joined on the live system.
pub fn wifi_in_use() -> bool {
    std::fs::read_dir("/etc/wpa_supplicant")
        .map(|d| {
            d.flatten().any(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("wpa_supplicant-") && n.ends_with(".conf")
            })
        })
        .unwrap_or(false)
}

/// etc/resolv.conf of the new system, while ours is in its place.
const SAVED: &str = "conf.zyvon-saved";

/// Everything the package tools need inside the new system, taken away
/// again on drop: devices, DNS, and no service starts.
struct Prepared {
    root: PathBuf,
    mounted: Vec<PathBuf>,
}

impl Prepared {
    fn new(root: &Path) -> Self {
        let mut mounted = Vec::new();
        for m in ["dev", "proc", "sys"] {
            let dst = root.join(m);
            if run("mount", &["--bind", &format!("/{m}"), dst.to_str().unwrap_or("")]).is_ok() {
                mounted.push(dst);
            }
        }
        // Names: this system's DNS settings. The new system's own file (the
        // image's; systemd makes the real one at the first start) is put
        // back afterwards.
        let dns = root.join("etc/resolv.conf");
        let _ = std::fs::rename(&dns, dns.with_extension(SAVED));
        if let Ok(text) = std::fs::read("/etc/resolv.conf") {
            let _ = std::fs::write(&dns, text);
        }
        let policy = root.join("usr/sbin/policy-rc.d");
        if std::fs::write(&policy, "#!/bin/sh\nexit 101\n").is_ok() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&policy, std::fs::Permissions::from_mode(0o755));
        }
        Prepared { root: root.to_path_buf(), mounted }
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.root.join("usr/sbin/policy-rc.d"));
        let dns = self.root.join("etc/resolv.conf");
        let _ = std::fs::remove_file(&dns);
        let _ = std::fs::rename(dns.with_extension(SAVED), &dns);
        for m in self.mounted.iter().rev() {
            crate::disk::umount(m);
        }
    }
}

/// Install the downloads into the new system at `root`. Never stops the
/// installation: what does not work now is tried again at the first start
/// (zyvon-driver-pending.timer). Returns the sentence for the user.
pub fn install_into(root: &Path, items: &[String], mut progress: impl FnMut(&str), mut log: impl FnMut(&str)) -> String {
    let names = items.join(", ");
    let ready = Prepared::new(root);
    let in_root = |args: &[&str]| {
        let mut c = Command::new(resolve_cmd("chroot"));
        c.arg(&ready.root).args([
            "/usr/bin/env", "-i", "HOME=/root", "LANG=C.UTF-8",
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "ZYVON_DRIVER_INSTALLER=1",
        ]);
        // (The tests pretend other hardware.)
        if let Ok(sys) = std::env::var("ZYVON_DRIVER_SYS") {
            c.arg(format!("ZYVON_DRIVER_SYS={sys}"));
        }
        c.arg(TOOL).args(args).stdin(Stdio::null());
        c
    };
    let mut args = vec!["install", "--progress"];
    args.extend(items.iter().map(String::as_str));
    let mut ok = false;
    match in_root(&args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(mut child) => {
            // stderr is a few short lines: read after stdout has ended.
            if let Some(out) = child.stdout.take() {
                for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    match parse_progress(&line) {
                        Some((pc, text)) => progress(&format!("{pc:>3}%  {text}")),
                        None => log(&line),
                    }
                }
            }
            if let Ok(o) = child.wait_with_output() {
                ok = o.status.success();
                for l in String::from_utf8_lossy(&o.stderr).lines() {
                    log(l);
                }
            }
        }
        Err(e) => log(&format!("zyvon-driver: {e}")),
    }
    if ok {
        return format!("Drivers installed: {names}");
    }
    let mut later = vec!["later"];
    later.extend(items.iter().map(String::as_str));
    if let Err(e) = in_root(&later).status() {
        log(&format!("zyvon-driver later: {e}"));
    }
    format!("Drivers not downloaded now ({names}): the new system gets them at its first start with internet")
}

/// "PROGRESS 43 NVIDIA driver: downloading" → (43, "NVIDIA driver: downloading")
fn parse_progress(line: &str) -> Option<(u8, &str)> {
    let rest = line.strip_prefix("PROGRESS ")?;
    let (pc, text) = rest.split_once(' ')?;
    Some((pc.parse().ok()?, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: &str = "missing\tnvidia\tGraphics\tNVIDIA GeForce RTX 3050 Mobile: NVIDIA driver 620 (now nouveau, slow)\t300\n\
ok\tgraphics\tGraphics\tAMD Radeon Vega Series (amdgpu)\t\n\
ok\topengl\t3D (Mesa)\tOpenGL and Vulkan\t\n\
missing\tprinter\tPrinter\tHP DeskJet 2700\t\n\
ok\twifi\tWi-Fi\tIntel Wi-Fi 6 AX200\t\n\
ok\tsound\tSound\tAMD HD Audio Controller\t\n\
ok\tprocessor\tProcessor\tAMD microcode\t\n";

    #[test]
    fn a_laptop_with_two_graphics_chips() {
        let f = parse(LAPTOP, &["wifi", "bluetooth", "audio"]);
        let keys: Vec<&str> = f.choices.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["nvidia", "printer", "wifi", "bluetooth", "audio"]);
        assert_eq!(f.choices[0].label, "NVIDIA driver");
        assert_eq!(f.choices[0].detail, "NVIDIA GeForce RTX 3050 Mobile");
        assert_eq!(f.choices[0].source, Source::Download(Some(300)));
        assert_eq!(f.choices[1].source, Source::Download(None));
        // Wi-Fi and sound are there; no Bluetooth adapter was found.
        assert_eq!(f.defaults(), ["nvidia", "printer", "wifi", "audio"]);
        assert_eq!(f.choices[3].detail, "not found in this computer");
        assert_eq!(f.ready, ["AMD Radeon Vega Series (amdgpu)"]);
        assert_eq!(downloads_from(&f.defaults(), &["wifi", "bluetooth", "audio"]), ["nvidia", "printer"]);
    }

    #[test]
    fn a_server_image_has_no_groups_and_offers_only_what_helps() {
        let list = "optional\tnvidia\tGraphics\tNVIDIA A2: NVIDIA driver 620 (now nouveau, slow)\t300\n\
missing\twifi\tWi-Fi\tIntel Wi-Fi 6 AX200\t2\noptional\tsound\tSound\tIntel HDA\t2\n";
        let f = parse(list, &[]);
        assert_eq!(f.defaults(), ["wifi"]);
        assert_eq!(f.all(), ["nvidia", "wifi", "sound"]);
        assert_eq!(downloads_from(&["wifi".to_string(), "audio".to_string()], &[]), ["wifi", "sound"]);
        assert!(f.choices.iter().all(|c| matches!(c.source, Source::Download(_))));
    }

    #[test]
    fn nothing_found_still_offers_what_is_on_the_medium() {
        let f = parse("", &["wifi", "bluetooth", "audio"]);
        assert_eq!(f.defaults(), ["wifi"]);
        assert_eq!(f.choices.len(), 3);
    }

    #[test]
    fn the_new_systems_own_files_come_back() {
        let root = std::env::temp_dir().join(format!("zyvon-prepared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("etc")).unwrap();
        std::fs::create_dir_all(root.join("usr/sbin")).unwrap();
        std::os::unix::fs::symlink("../run/systemd/resolve/stub-resolv.conf", root.join("etc/resolv.conf")).unwrap();
        {
            // (As a normal user the mounts fail; the files are what counts.)
            let p = Prepared::new(&root);
            assert!(!p.root.join("etc/resolv.conf").is_symlink(), "a plain file while packages are installed");
            assert!(root.join("usr/sbin/policy-rc.d").exists());
        }
        assert!(root.join("etc/resolv.conf").is_symlink());
        assert!(!root.join("etc/resolv.conf.zyvon-saved").is_symlink());
        assert!(!root.join("usr/sbin/policy-rc.d").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn progress_lines() {
        assert_eq!(parse_progress("PROGRESS 43 NVIDIA driver: downloading"), Some((43, "NVIDIA driver: downloading")));
        assert_eq!(parse_progress("Installed: nvidia"), None);
        assert_eq!(parse_progress("PROGRESS x y"), None);
    }

    #[test]
    fn networks() {
        let n = parse_networks("92\twpa\tHome net\n40\topen\tCafé\tx\nbad\n30\tenterprise\t\n");
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].signal, n[0].security.as_str(), n[0].name.as_str()), (92, "wpa", "Home net"));
        assert_eq!(n[1].name, "Café\tx");
    }

    #[test]
    fn jobs_report_when_they_are_done() {
        let mut j = Jobs::default();
        j.start(|| Event::Online(true));
        for _ in 0..200 {
            if let Some(Event::Online(b)) = j.finished().pop() {
                assert!(b);
                assert!(j.running.is_empty());
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the job never reported");
    }
}
