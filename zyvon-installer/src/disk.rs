//! Disk discovery and partitioning.

use crate::common::Disk;
use crate::proc;
use std::io;
use std::path::Path;

/// Parse a human-readable size from lsblk ("8G", "930M", "512K") into bytes.
fn parse_size(s: &str) -> u64 {
    let s = s.trim();
    if s.is_empty() {
        return 0;
    }
    // Plain number = bytes.
    if let Ok(v) = s.parse::<u64>() {
        return v;
    }
    let (num, suffix) = s.split_at(s.len() - 1);
    let mult: u64 = match suffix {
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        "P" => 1 << 50,
        _ => 1,
    };
    num.trim().parse::<f64>().map(|v| (v * mult as f64) as u64).unwrap_or(0)
}

/// Smallest disk the installer accepts: the installed system alone takes
/// about 2.7 GB (smaller disks always failed half-way, after the wipe).
pub const MIN_DISK_BYTES: u64 = 4 << 30;

/// Devices under 1 GB are not listed at all (empty card readers, eMMC boot
/// areas); 1-4 GB disks are listed as "too small" so the user sees why.
const HIDE_BELOW_BYTES: u64 = 1 << 30;

/// Kernel names that are never install targets, even when lsblk calls them
/// a disk: RAM swap (zram — every zyvon image has one), RAM disks, loop and
/// network block devices, CD and floppy drives, device-mapper, RAID and ZFS
/// volumes.
const NOT_A_DISK: &[&str] = &["zram", "ram", "loop", "nbd", "sr", "fd", "dm-", "md", "zd"];

fn text(v: &serde_json::Value) -> String {
    v.as_str().unwrap_or("").trim().to_string()
}

/// lsblk flags are JSON booleans (util-linux ≥ 2.33) or "0"/"1" strings.
fn flag(v: &serde_json::Value) -> bool {
    v.as_bool()
        .unwrap_or_else(|| matches!(v.as_str(), Some("1") | Some("true")))
}

fn size_of(v: &serde_json::Value) -> u64 {
    v.as_u64().or_else(|| v.as_str().map(parse_size)).unwrap_or(0)
}

/// Why a disk must not be erased now: it (or a partition, or something
/// built on top of it) is mounted, swapped on or held by device-mapper/RAID.
/// The live medium — the USB stick the installer reads the system from —
/// is named as such.
fn in_use(dev: &serde_json::Value) -> Option<String> {
    let mut found = None;
    let mut stack = vec![dev];
    while let Some(d) = stack.pop() {
        let mp = text(&d["mountpoint"]);
        if mp.starts_with("/run/live/") || mp == "/run/live" {
            return Some("the zyvon install medium (live system)".to_string());
        }
        if found.is_none() {
            let ty = text(&d["type"]);
            if mp == "[SWAP]" {
                found = Some("active swap".to_string());
            } else if !mp.is_empty() {
                found = Some(format!("mounted at {mp}"));
            } else if matches!(ty.as_str(), "lvm" | "crypt" | "dm" | "mpath") || ty.starts_with("raid") {
                found = Some(format!("used by {ty}"));
            }
        }
        if let Some(children) = d["children"].as_array() {
            stack.extend(children.iter());
        }
    }
    found
}

/// `ext4 "home"` for a partition, None when it has no known filesystem.
fn fs_desc(d: &serde_json::Value) -> Option<String> {
    let fs = text(&d["fstype"]);
    let label = text(&d["label"]);
    match (fs.is_empty(), label.is_empty()) {
        (true, true) => None,
        (false, true) => Some(fs),
        (true, false) => Some(format!("\"{label}\"")),
        (false, false) => Some(format!("{fs} \"{label}\"")),
    }
}

/// What is on a disk now, e.g. `3 partitions: vfat "EFI", ext4, swap`.
fn contents(dev: &serde_json::Value) -> String {
    let parts: Vec<&serde_json::Value> = dev["children"]
        .as_array()
        .map(|c| c.iter().filter(|c| text(&c["type"]) == "part").collect())
        .unwrap_or_default();
    if parts.is_empty() {
        // A filesystem on the whole disk (an ISO written to a stick) or nothing.
        return fs_desc(dev).unwrap_or_else(|| "no partitions".to_string());
    }
    let n = parts.len();
    let mut names: Vec<String> = parts
        .iter()
        .take(3)
        .map(|p| fs_desc(p).unwrap_or_else(|| "unformatted".to_string()))
        .collect();
    if n > 3 {
        names.push("…".to_string());
    }
    format!("{n} partition{}: {}", if n == 1 { "" } else { "s" }, names.join(", "))
}

/// The disks of an `lsblk -J -b -o NAME,TYPE,SIZE,MODEL,TRAN,RM,RO,MOUNTPOINT,FSTYPE,LABEL`
/// tree. Disks that cannot be installed to are kept, with the reason, so
/// the user sees them and why; `Disk::usable` tells them apart.
pub fn disks_from_lsblk(json: &serde_json::Value, min_bytes: u64) -> Vec<Disk> {
    let Some(items) = json["blockdevices"].as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|dev| {
            let name = text(&dev["name"]);
            if name.is_empty() || NOT_A_DISK.iter().any(|p| name.starts_with(p)) {
                return None;
            }
            let ty = text(&dev["type"]);
            if !ty.is_empty() && ty != "disk" {
                return None;
            }
            let size_bytes = size_of(&dev["size"]);
            if size_bytes < HIDE_BELOW_BYTES.min(min_bytes) {
                return None;
            }
            let unusable = if let Some(why) = in_use(dev) {
                Some(format!("in use: {why}"))
            } else if flag(&dev["ro"]) {
                Some("read-only".to_string())
            } else if size_bytes < min_bytes {
                Some(format!("too small (needs {} GB)", min_bytes.div_ceil(1 << 30)))
            } else {
                None
            };
            Some(Disk {
                name,
                size_bytes,
                model: text(&dev["model"]),
                removable: flag(&dev["rm"]),
                tran: text(&dev["tran"]),
                contents: contents(dev),
                unusable,
            })
        })
        .collect()
}

/// Every disk of the machine, usable or not (see `disks_from_lsblk`).
pub fn discover_disks() -> io::Result<Vec<Disk>> {
    let out = proc::run(
        "lsblk",
        &["-J", "-b", "-o", "NAME,TYPE,SIZE,MODEL,TRAN,RM,RO,MOUNTPOINT,FSTYPE,LABEL"],
    )?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| {
        io::Error::new(io::ErrorKind::InvalidData, format!("bad lsblk output: {e}"))
    })?;
    Ok(disks_from_lsblk(&json, MIN_DISK_BYTES))
}

/// The kernel name of a disk given as `sda`, `/dev/sda` or a link such as
/// `/dev/disk/by-id/…`.
pub fn kernel_name(disk: &str) -> String {
    let disk = disk.trim();
    if disk.starts_with('/') {
        if let Ok(real) = std::fs::canonicalize(disk)
            && let Some(name) = real.file_name()
        {
            return name.to_string_lossy().into_owned();
        }
        return disk.trim_start_matches("/dev/").to_string();
    }
    disk.to_string()
}

/// The disk to install to, re-checked right before it is erased: it must
/// exist and must not be in use (mounted, the live medium, swap, …).
pub fn target_disk(wanted: &str) -> io::Result<Disk> {
    choose_disk(discover_disks()?, &kernel_name(wanted))
}

fn choose_disk(disks: Vec<Disk>, name: &str) -> io::Result<Disk> {
    let names: Vec<String> = disks.iter().filter(|d| d.usable()).map(|d| d.name.clone()).collect();
    let Some(disk) = disks.into_iter().find(|d| d.name == name) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "no disk named {name:?} (disks that can be installed to: {})",
                if names.is_empty() { "none".to_string() } else { names.join(", ") }
            ),
        ));
    };
    if let Some(why) = &disk.unusable {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not installing to {name}: {why}"),
        ));
    }
    Ok(disk)
}

/// The device path for a disk name, e.g. "sda" -> "/dev/sda".
pub fn dev_path(name: &str) -> String {
    if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/dev/{name}")
    }
}

/// Partition `n` of `disk` by the kernel's rule: a disk whose name ends in
/// a digit gets a `p` before the number (nvme0n1p1, mmcblk0p1, loop0p1),
/// others do not (sda1, vda1, sdp1).
pub fn partition_path(disk: &str, n: usize) -> String {
    if disk.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{disk}p{n}")
    } else {
        format!("{disk}{n}")
    }
}

/// Partition layout we produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionScheme {
    /// GPT with an ESP (EFI system partition) + root (+ optional swap).
    Efi,
    /// MBR (BIOS) with a single root partition (+ optional swap).
    Bios,
}

/// Partition a disk. `hostname` is used as the ext4 label; `swap` adds an
/// auto-sized swap partition (skipped when the disk is too small).
pub fn partition_disk(
    disk: &Disk,
    layout: PartitionScheme,
    hostname: &str,
    swap: bool,
) -> io::Result<PartitionResult> {
    let dev = dev_path(&disk.name);

    // Wipe any existing partition table signature.
    let _ = proc::run("sgdisk", &["--zap-all", &dev]);
    let _ = proc::run("wipefs", &["--all", &dev]);
    // (sfdisk refuses a disk while udev still looks into an old partition)
    let _ = proc::run("udevadm", SETTLE);

    let swap_mb = if swap { swap_size_mb(disk.size_bytes) } else { None };

    let part = |n: usize| partition_path(&dev, n);

    match layout {
        PartitionScheme::Efi => {
            let esp = part(1);
            let (root, swap_dev) = if swap_mb.is_some() { (part(3), Some(part(2))) } else { (part(2), None) };
            let script = match swap_mb {
                Some(mb) => format!("label: gpt\n,512M,U,\n,{mb}M,S,\n,,L\n"),
                None => "label: gpt\n,512M,U,\n,,L\n".to_string(),
            };
            // (sgdisk --zap-all + wipefs --all above already cleaned the
            // disk; sfdisk itself creates the fresh GPT with the script.)
            write_stdin("sfdisk", &[&dev], &script)?;
            partitions_ready(&dev, if swap_mb.is_some() { 3 } else { 2 })?;

            proc::run("mkfs.fat", &["-F32", "-n", "EFI", &esp])?;
            proc::run("mkfs.ext4", &["-F", "-L", hostname, &root])?;
            if let Some(sd) = &swap_dev {
                proc::run("mkswap", &["-f", sd])?;
            }
            Ok(PartitionResult { disk: dev.clone(), layout, esp: Some(esp), root, swap: swap_dev })
        }
        PartitionScheme::Bios => {
            // Swap FIRST, then root fills the rest (root must be last when
            // it uses the "rest of the disk" size). Boot flag on the root.
            let (root, swap_dev) = match swap_mb {
                Some(_) => (part(2), Some(part(1))),
                None => (part(1), None),
            };
            let script = match swap_mb {
                Some(mb) => format!("label: dos\n,{mb}M,S,\n,,L,*\n"),
                None => "label: dos\n,,L,*\n".to_string(),
            };
            write_stdin("sfdisk", &[&dev], &script)?;
            partitions_ready(&dev, if swap_mb.is_some() { 2 } else { 1 })?;
            proc::run("mkfs.ext4", &["-F", "-L", hostname, &root])?;
            if let Some(sd) = &swap_dev {
                proc::run("mkswap", &["-f", sd])?;
            }
            Ok(PartitionResult { disk: dev.clone(), layout, esp: None, root, swap: swap_dev })
        }
    }
}

const SETTLE: &[&str] = &["settle", "--timeout=30"];

/// Wait until the new partitions are there to stay. Whenever a program closes
/// the whole disk after writing, udev has the partition table read again, and
/// the partitions are gone for that moment (2 ms, 30 on an eMMC disk): mkfs
/// right after partprobe may not find them. `udevadm settle` returns after it.
fn partitions_ready(dev: &str, count: usize) -> io::Result<()> {
    for _ in 0..10 {
        let _ = proc::run("partprobe", &[dev]);
        let _ = proc::run("udevadm", SETTLE);
        if (1..=count).all(|n| Path::new(&partition_path(dev, n)).exists()) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    Err(io::Error::other(format!("{dev} is partitioned, but Linux does not show its partitions")))
}

/// Auto swap sizing: 1G under 12G disk, 4G under 32G, 8G above. Returns
/// MiB, or None when the disk is too small for a meaningful swap.
fn swap_size_mb(disk_bytes: u64) -> Option<u64> {
    let gib = disk_bytes / (1 << 30);
    if gib >= 32 {
        Some(8 * 1024)
    } else if gib >= 12 {
        Some(4 * 1024)
    } else if gib >= 6 {
        Some(1024)
    } else {
        None
    }
}

fn write_stdin(cmd: &str, args: &[&str], input: &str) -> io::Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(crate::proc::resolve_cmd(cmd))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let sin = child.stdin.as_mut().expect("piped stdin");
        sin.write_all(input.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            format!(
                "`{} {}` failed: {}",
                cmd,
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PartitionResult {
    /// The whole disk, e.g. /dev/nvme0n1 (where GRUB goes on BIOS).
    pub disk: String,
    pub layout: PartitionScheme,
    pub esp: Option<String>,
    pub root: String,
    pub swap: Option<String>,
}

/// Mount a filesystem at `mountpoint` (creating the dir).
pub fn mount(src: &str, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    proc::run("mount", &[src, dst.to_str().unwrap_or("")])?;
    Ok(())
}

pub fn umount(dst: &Path) {
    let _ = proc::run("umount", &[dst.to_str().unwrap_or("")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC booted from the zyvon stick, as util-linux 2.41 prints it.
    const PC: &str = r#"{"blockdevices":[
      {"name":"sda","type":"disk","size":30752636928,"model":"SanDisk 3.2Gen1","tran":"usb","rm":true,"ro":false,"mountpoint":null,"fstype":"iso9660","label":"ZYVON_1_42_1",
       "children":[
        {"name":"sda1","type":"part","size":1400000000,"model":null,"tran":null,"rm":true,"ro":false,"mountpoint":"/run/live/medium","fstype":"iso9660","label":"ZYVON_1_42_1"},
        {"name":"sda2","type":"part","size":5000000,"model":null,"tran":null,"rm":true,"ro":false,"mountpoint":null,"fstype":"vfat","label":"ZYVON_EFI"}]},
      {"name":"loop0","type":"loop","size":1300000000,"model":null,"tran":null,"rm":false,"ro":true,"mountpoint":"/run/live/rootfs/filesystem.squashfs","fstype":"squashfs","label":null},
      {"name":"zram0","type":"disk","size":8589934592,"model":null,"tran":null,"rm":false,"ro":false,"mountpoint":"[SWAP]","fstype":"swap","label":"zram0"},
      {"name":"nvme0n1","type":"disk","size":512110190592,"model":"Samsung SSD 980 PRO 500GB","tran":"nvme","rm":false,"ro":false,"mountpoint":null,"fstype":null,"label":null,
       "children":[
        {"name":"nvme0n1p1","type":"part","size":104857600,"mountpoint":null,"fstype":"vfat","label":"SYSTEM"},
        {"name":"nvme0n1p2","type":"part","size":16777216,"mountpoint":null,"fstype":null,"label":null},
        {"name":"nvme0n1p3","type":"part","size":500000000000,"mountpoint":null,"fstype":"ntfs","label":"Windows"},
        {"name":"nvme0n1p4","type":"part","size":600000000,"mountpoint":null,"fstype":"ntfs","label":null}]},
      {"name":"sdb","type":"disk","size":2147483648,"model":"Flash","tran":"usb","rm":true,"ro":false,"mountpoint":null,"fstype":"vfat","label":"SMALL"},
      {"name":"sdc","type":"disk","size":0,"model":"Card Reader","tran":"usb","rm":true,"ro":false,"mountpoint":null,"fstype":null,"label":null},
      {"name":"sr0","type":"rom","size":1073741312,"model":"DVD","tran":"sata","rm":true,"ro":false,"mountpoint":null,"fstype":null,"label":null}
    ]}"#;

    /// Older util-linux (flags and sizes as strings), with disks in use.
    const SERVER: &str = r#"{"blockdevices":[
      {"name":"vda","type":"disk","size":"21474836480","model":null,"tran":null,"rm":"0","ro":"0","mountpoint":null,"fstype":null,"label":null},
      {"name":"vdb","type":"disk","size":"21474836480","model":null,"tran":null,"rm":"0","ro":"1","mountpoint":null,"fstype":null,"label":null},
      {"name":"sdd","type":"disk","size":"64424509440","model":"Data","tran":"sata","rm":"0","ro":"0","mountpoint":null,
       "children":[{"name":"sdd1","type":"part","size":"64424509440","mountpoint":null,"fstype":"LVM2_member","label":null,
         "children":[{"name":"vg-data","type":"lvm","size":"64424509440","mountpoint":"/data","fstype":"ext4","label":null}]}]},
      {"name":"sde","type":"disk","size":"64424509440","model":"Old","tran":"sata","rm":"0","ro":"0","mountpoint":null,
       "children":[{"name":"sde1","type":"part","size":"64424509440","mountpoint":"[SWAP]","fstype":"swap","label":null}]},
      {"name":"sdf","type":"disk","size":"64424509440","model":"Raid","tran":"sata","rm":"0","ro":"0","mountpoint":null,
       "children":[{"name":"sdf1","type":"part","size":"64424509440","mountpoint":null,"fstype":"linux_raid_member","label":null,
         "children":[{"name":"md0","type":"raid1","size":"64424509440","mountpoint":null,"fstype":null,"label":null}]}]}
    ]}"#;

    fn parse(json: &str) -> Vec<Disk> {
        disks_from_lsblk(&serde_json::from_str(json).unwrap(), MIN_DISK_BYTES)
    }

    fn by_name<'a>(disks: &'a [Disk], name: &str) -> &'a Disk {
        disks.iter().find(|d| d.name == name).unwrap()
    }

    #[test]
    fn ram_swap_cd_and_empty_slots_are_not_listed() {
        let disks = parse(PC);
        let names: Vec<&str> = disks.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["sda", "nvme0n1", "sdb"]);
    }

    #[test]
    fn the_live_stick_cannot_be_chosen() {
        let disks = parse(PC);
        let stick = by_name(&disks, "sda");
        assert!(!stick.usable());
        assert!(stick.unusable.as_deref().unwrap().contains("install medium"), "{:?}", stick.unusable);
        assert_eq!(stick.contents, r#"2 partitions: iso9660 "ZYVON_1_42_1", vfat "ZYVON_EFI""#);
        // Only the internal disk is offered.
        let usable: Vec<&str> = disks.iter().filter(|d| d.usable()).map(|d| d.name.as_str()).collect();
        assert_eq!(usable, ["nvme0n1"]);
    }

    #[test]
    fn contents_and_sizes() {
        let disks = parse(PC);
        let nvme = by_name(&disks, "nvme0n1");
        assert_eq!(nvme.contents, r#"4 partitions: vfat "SYSTEM", unformatted, ntfs "Windows", …"#);
        assert_eq!(nvme.kind(), "Samsung SSD 980 PRO 500GB, NVMe");
        let small = by_name(&disks, "sdb");
        assert_eq!(small.unusable.as_deref(), Some("too small (needs 4 GB)"));
        assert_eq!(small.contents, r#"vfat "SMALL""#);
    }

    #[test]
    fn disks_in_use_are_refused() {
        let disks = parse(SERVER);
        assert!(by_name(&disks, "vda").usable());
        assert_eq!(by_name(&disks, "vda").contents, "no partitions");
        assert_eq!(by_name(&disks, "vda").kind(), "virtio");
        assert_eq!(by_name(&disks, "vdb").unusable.as_deref(), Some("read-only"));
        assert_eq!(by_name(&disks, "sdd").unusable.as_deref(), Some("in use: mounted at /data"));
        assert_eq!(by_name(&disks, "sde").unusable.as_deref(), Some("in use: active swap"));
        assert_eq!(by_name(&disks, "sdf").unusable.as_deref(), Some("in use: used by raid1"));
    }

    #[test]
    fn choosing_a_disk() {
        assert_eq!(choose_disk(parse(PC), "nvme0n1").unwrap().name, "nvme0n1");
        let e = choose_disk(parse(PC), "sda").unwrap_err().to_string();
        assert!(e.contains("not installing to sda") && e.contains("install medium"), "{e}");
        let e = choose_disk(parse(PC), "zram0").unwrap_err().to_string();
        assert!(e.contains("no disk named") && e.contains("nvme0n1"), "{e}");
        let e = choose_disk(parse(SERVER), "sdx").unwrap_err().to_string();
        assert!(e.contains("can be installed to: vda"), "{e}");
    }

    #[test]
    fn disk_names() {
        assert_eq!(kernel_name("sda"), "sda");
        assert_eq!(kernel_name(" nvme0n1 "), "nvme0n1");
        assert_eq!(kernel_name("/dev/zyvon-test-no-such-disk"), "zyvon-test-no-such-disk");
        // A /dev/disk/by-id style link resolves to the kernel name.
        let dir = std::env::temp_dir().join(format!("zyvon-disk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("usb-Some_Stick-0:0");
        std::os::unix::fs::symlink("/dev/null", &link).unwrap();
        assert_eq!(kernel_name(link.to_str().unwrap()), "null");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partition_names_follow_the_kernel_rule() {
        assert_eq!(partition_path("/dev/sda", 1), "/dev/sda1");
        assert_eq!(partition_path("/dev/sdp", 1), "/dev/sdp1");
        assert_eq!(partition_path("/dev/vda", 3), "/dev/vda3");
        assert_eq!(partition_path("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
        assert_eq!(partition_path("/dev/mmcblk0", 1), "/dev/mmcblk0p1");
        assert_eq!(partition_path("/dev/loop0", 1), "/dev/loop0p1");
    }

    #[test]
    fn swap_sizes() {
        assert_eq!(swap_size_mb(4 << 30), None);
        assert_eq!(swap_size_mb(8 << 30), Some(1024));
        assert_eq!(swap_size_mb(20 << 30), Some(4096));
        assert_eq!(swap_size_mb(500 << 30), Some(8192));
    }
}
