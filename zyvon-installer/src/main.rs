//! zyvon OS installer + updater — single binary, dispatched by argv[0] or subcommand.
//!
//! Interactive: `zyvon-install` (guided archinstall-style TUI, works offline).
//! Unattended:  `zyvon-install --disk vda [flags]`.

mod common;
mod config;
mod disk;
mod http_client;
mod install;
mod proc;
mod ui;
mod update;

use crate::config::Config;
use crate::install::InstallOptions;

fn main() {
    let argv0 = std::env::args().next().unwrap_or_default();
    // Dispatch by argv[0]: zyvon-update is the updater.
    let invoked_as_update = argv0.contains("zyvon-update");

    let args: Vec<String> = std::env::args().skip(1).collect();

    if invoked_as_update {
        std::process::exit(run_update(&args));
    }

    // First arg may be a subcommand (install/update) for clarity.
    match args.first().map(|s| s.as_str()) {
        Some("update") | Some("--update") => std::process::exit(run_update(&args[1..])),
        _ => std::process::exit(run_installer(&args)),
    }
}

fn run_update(args: &[String]) -> i32 {
    // zyvon OS updates via the package managers; this is a friendly alias.
    // Anything but the known options must never start an update (it used
    // to: `zyvon-update --help` applied the latest release).
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!(
            "{}",
            concat!(
                "zyvon-update — update zyvon OS\n",
                "\n",
                "The everyday command is:  sudo pkx -Syu   (or pkx -Syu, pkx -iyu)\n",
                "It updates everything in one go; you never need zyvon-update.\n",
                "\n",
                "Usage: zyvon-update [--check | --apply | --fix-identity]\n",
                "\n",
                "  (no option)     the same as pkx -Syu: Debian packages, the newest\n",
                "                  release of this edition, then AUR packages\n",
                "  --apply         only Debian packages + the release (pkx -Syu runs it)\n",
                "  --check         only report whether a newer release exists\n",
                "  --fix-identity  restore the zyvon os-release / branding\n",
                "  -h, --help      this help\n",
                "\n",
                "Asks for your password once (sudo), never once per step.\n",
            )
        );
        return 0;
    }
    if let Some(bad) = args
        .iter()
        .find(|a| !matches!(a.as_str(), "--check" | "--apply" | "--fix-identity"))
    {
        eprintln!("zyvon-update: unknown option '{bad}' (see zyvon-update --help)");
        return 2;
    }
    let check = args.iter().any(|a| a == "--check");
    let fix_identity = args.iter().any(|a| a == "--fix-identity");
    let apply = args.iter().any(|a| a == "--apply");
    // Everything but --check changes the system. Run as a normal user, each
    // step's systemctl call used to raise its own polkit password prompt
    // (and apt failed with code 100): become root once, here, instead.
    if !check && !is_root() {
        reexec_root();
    }
    // Plain `zyvon-update` is the whole update, exactly `pkx -Syu`, so it
    // does not matter which of the two people type. pkx itself runs
    // `zyvon-update --apply` for the release part (no loop).
    if !check && !fix_identity && !apply {
        if let Some(pkx) = find_in_path("pkx") {
            use std::os::unix::process::CommandExt;
            let err = std::process::Command::new(&pkx).arg("-Syu").exec();
            eprintln!("zyvon-update: could not start pkx ({err}); updating without it");
        }
    }
    // Machine state from install time (site URL used for the release layer).
    let state: Option<crate::common::InstallState> =
        std::fs::read_to_string("/etc/zyvon/install.json")
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());

    let res = if fix_identity {
        update::run_fix_identity()
    } else if check {
        update::run_check(state)
    } else {
        update::run_apply(state, "")
    };

    match res {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

unsafe extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}

fn is_root() -> bool {
    unsafe { libc_geteuid() == 0 }
}

/// Run this same command again under sudo: one password prompt for the
/// whole update.
fn reexec_root() -> ! {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().unwrap_or_else(|_| "zyvon-update".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let err = std::process::Command::new("sudo").arg(&exe).args(&args).exec();
    eprintln!("zyvon-update: root is needed and sudo failed: {err}");
    std::process::exit(1);
}

fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn run_installer(args: &[String]) -> i32 {
    // --help/--version must work without root (friendly before the guard).
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        return 0;
    }
    // The installer parts disks and formats filesystems, so it MUST run as
    // root. Fail early with a clear message instead of a cryptic
    // "sfdisk: cannot open /dev/...: permission denied" from deep in a run.
    // (No SUID/drop: just a friendly guard — run it with `sudo`.)
    let euid = std::process::Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().unwrap_or(0))
        .unwrap_or(0);
    if euid != 0 {
        eprintln!("error: zyvon-install needs root (it partitions disks).");
        eprintln!("       Re-run with:  sudo zyvon-install{}", if args.is_empty() { "" } else { " <your options>" });
        return 1;
    }

    let mut cfg = Config::default();
    let mut disk_flag: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let next = || args.get(i + 1).cloned();
        match a.as_str() {
            "--disk" => {
                disk_flag = next();
                i += 1;
            }
            "--hostname" => {
                if let Some(v) = next() {
                    cfg.hostname = v;
                }
                i += 1;
            }
            "--user" => {
                if let Some(v) = next() {
                    cfg.username = v;
                }
                i += 1;
            }
            "--password" => {
                if let Some(v) = next() {
                    cfg.password = v;
                }
                i += 1;
            }
            "--root-password" => {
                if let Some(v) = next() {
                    cfg.root_password = v;
                }
                i += 1;
            }
            "--keymap" => {
                if let Some(v) = next() {
                    cfg.keymap = v.to_ascii_lowercase();
                }
                i += 1;
            }
            "--timezone" => {
                if let Some(v) = next() {
                    cfg.timezone = v;
                }
                i += 1;
            }
            "--site" => {
                if let Some(v) = next() {
                    cfg.site_url = v;
                }
                i += 1;
            }
            "--swap" => {
                cfg.swap = true;
            }
            "--no-swap" => {
                cfg.swap = false;
            }
            "--bios" => {
                cfg.layout = crate::disk::PartitionScheme::Bios;
            }
            "--efi" => {
                cfg.layout = crate::disk::PartitionScheme::Efi;
            }
            "--drivers" => {
                if let Some(v) = next() {
                    cfg.drivers = parse_drivers(&v);
                }
                i += 1;
            }
            "--ssh" | "--enable-ssh" => {
                cfg.ssh = true;
            }
            "--version" => {
                i += 1; // accepted for compatibility; version comes from env
            }
            "--help" | "-h" => {
                print_usage();
                return 0;
            }
            _ => {}
        }
        i += 1;
    }

    // ── Interactive: guided TUI ──
    if disk_flag.is_none() {
        let disks = match disk::discover_disks() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("Failed to discover disks: {e}");
                return 1;
            }
        };
        if !disks.iter().any(|d| d.usable()) {
            eprintln!("No disk to install to.");
            for d in &disks {
                eprintln!("  {}: {}", d.describe(), d.unusable.as_deref().unwrap_or(""));
            }
            return 1;
        }
        return match ui::run(disks) {
            Ok(Some(final_cfg)) => {
                // The TUI runs the install itself and shows the result on its
                // Done screen — never run it a second time here.
                if final_cfg.installed {
                    0
                } else {
                    match &final_cfg.install_error {
                        Some(e) => eprintln!("Installation failed: {e}"),
                        None => eprintln!("Installation did not complete."),
                    }
                    eprintln!("Details: /tmp/zyvon-install.log");
                    1
                }
            }
            Ok(None) => {
                eprintln!("Cancelled.");
                0
            }
            Err(e) => {
                eprintln!("TUI error: {e}");
                1
            }
        };
    }

    // ── Unattended: flags fully describe the install ──
    cfg.disk = disk_flag.unwrap_or_default();
    install_and_report(&cfg)
}

fn parse_drivers(spec: &str) -> Vec<String> {
    // --drivers wifi,bluetooth,audio | all | none
    let spec = spec.trim().to_ascii_lowercase();
    if spec == "all" {
        return crate::install::DRIVER_GROUPS
            .iter()
            .map(|(g, _)| g.to_string())
            .collect();
    }
    if spec.is_empty() || spec == "none" {
        return Vec::new();
    }
    let known: Vec<&str> = crate::install::DRIVER_GROUPS.iter().map(|(g, _)| *g).collect();
    spec.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| known.contains(&s.as_str()))
        .collect()
}

fn install_and_report(cfg: &Config) -> i32 {
    let opts = InstallOptions {
        disk: cfg.disk.clone(),
        layout: cfg.layout,
        swap: cfg.swap,
        hostname: cfg.hostname.clone(),
        username: cfg.username.clone(),
        password: cfg.password.clone(),
        root_password: cfg.root_password.clone(),
        keymap: cfg.keymap.clone(),
        timezone: cfg.timezone.clone(),
        site_url: cfg.site_url.clone(),
        version: env_version(),
        drivers: cfg.drivers.clone(),
        ssh: cfg.ssh,
    };

    println!();
    println!("Installing zyvon OS v{} ...", opts.version);
    println!();

    match install::run_install(&opts, ui::print_step) {
        Ok(state) => {
            println!();
            println!("✓ Installation complete.");
            println!("   Hostname:  {}", opts.hostname);
            println!("   User:      {}", opts.username);
            if !state.token.is_empty() {
                println!(
                    "   Enrolled:  {} (token {})",
                    state.site_url,
                    &state.token[..state.token.len().min(12)]
                );
            }
            println!();
            println!("Remove the install medium and reboot.");
            0
        }
        Err(e) => {
            eprintln!("✗ Installation failed: {e}");
            eprintln!("  Details: /tmp/zyvon-install.log");
            1
        }
    }
}

fn env_version() -> String {
    crate::common::distro_version()
}

fn print_usage() {
    println!(
        "zyvon OS installer\n\n\
USAGE:\n\
  zyvon-install                     Interactive guided TUI (offline)\n\
  zyvon-install --disk sda [opts]   Unattended install\n\
  zyvon-update (--check|--apply)    apt update/upgrade (same as pacman -Syu)\n\
  zyvon-update --fix-identity       repair /etc/os-release when a Debian\n\
                                       package overwrote the zyvon branding\n\
OPTIONS:\n\
  --disk <dev>         Target disk (e.g. sda)\n\
  --hostname <name>    Hostname (default: zyvon)\n\
  --user <user>        Username  (default: zyvon)\n\
  --password <pass>    User password (default: zyvon)\n\
  --root-password <p>  Root password (default: root login disabled)\n\
  --keymap <layout>    Console keymap: et, us, fi, de, … (default: us)\n\
  --timezone <tz>      e.g. Europe/Tallinn (default: UTC)\n\
  --site <url>         Enrollment server (default: https://zyvon.download)\n\
  --swap | --no-swap   Create a swap partition (default: swap on)\n\
  --drivers <list>     Driver groups: wifi,bluetooth,audio | all | none (default: wifi)\n\
  --ssh                Enable sshd on the installed system (server-ready)\n\
  --efi | --bios       Partition layout (default: detected from how the ISO booted)\n\
  --version <ver>      Version to record\n\
  -h, --help           Show this help\n"
    );
}
