//! zyvon OS installer + updater — single binary, dispatched by argv[0] or subcommand.
//!
//! Interactive: `zyvon-install` (guided archinstall-style TUI, works offline).
//! Unattended:  `zyvon-install --disk vda [flags]`.

mod common;
mod config;
mod disk;
mod drivers;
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
        // (A leading "update" is what the sudo re-exec below passes.)
        let rest = match args.first().map(String::as_str) {
            Some("update") => &args[1..],
            _ => &args[..],
        };
        std::process::exit(run_update(rest));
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
        reexec_root(args);
    }
    // Plain `zyvon-update` is the whole update, exactly `pkx -Syu`, so it
    // does not matter which of the two people type. pkx itself runs
    // `zyvon-update --apply` for the release part (no loop).
    if !check
        && !fix_identity
        && !apply
        && let Some(pkx) = find_in_path("pkx")
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&pkx).arg("-Syu").exec();
        eprintln!("zyvon-update: could not start pkx ({err}); updating without it");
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

/// Run this same update again under sudo: one password prompt for the
/// whole update. The `update` subcommand is passed explicitly: the binary
/// path sudo runs (/proc/self/exe) may be named zyvon-install — a link
/// resolves to it — and that name alone would start the installer.
fn reexec_root(args: &[String]) -> ! {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().unwrap_or_else(|_| "zyvon-update".into());
    let err = std::process::Command::new("sudo").arg(&exe).arg("update").args(args).exec();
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
    // Options are checked before anything else: a mistyped one used to be
    // ignored (`--pasword x` installed with the default password).
    let mut cfg = Config::default();
    let disk_flag = match parse_install_args(args, &mut cfg) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("zyvon-install: {e} (see zyvon-install --help)");
            return 2;
        }
    };
    // The installer parts disks and formats filesystems, so it MUST run as
    // root. Fail early with a clear message instead of a cryptic
    // "sfdisk: cannot open /dev/...: permission denied" from deep in a run.
    // (No SUID/drop: just a friendly guard — run it with `sudo`.)
    if !is_root() {
        eprintln!("error: zyvon-install needs root (it partitions disks).");
        eprintln!("       Re-run with:  sudo zyvon-install{}", if args.is_empty() { "" } else { " <your options>" });
        return 1;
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
        // Options given without --disk preset the guided installer.
        return match ui::run(disks, cfg) {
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
    if cfg.drivers_auto || cfg.drivers_all {
        let found = drivers::find();
        cfg.drivers = if cfg.drivers_all { found.all() } else { found.defaults() };
    }
    install_and_report(&cfg)
}

/// The installer's options, into `cfg`; returns the --disk value. Unknown
/// options and options without their value are errors.
fn parse_install_args(args: &[String], cfg: &mut Config) -> Result<Option<String>, String> {
    let mut disk = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--disk" => disk = Some(value()?),
            "--hostname" => cfg.hostname = value()?,
            "--user" => cfg.username = value()?,
            "--password" => cfg.password = value()?,
            "--root-password" => cfg.root_password = value()?,
            "--keymap" => cfg.keymap = value()?.to_ascii_lowercase(),
            "--timezone" => cfg.timezone = value()?,
            "--site" => cfg.site_url = value()?,
            "--drivers" => {
                let spec = value()?;
                cfg.drivers_auto = spec.trim().eq_ignore_ascii_case("auto");
                cfg.drivers_all = spec.trim().eq_ignore_ascii_case("all");
                if !cfg.drivers_auto {
                    cfg.drivers = parse_drivers(&spec)?;
                }
            }
            "--swap" => cfg.swap = true,
            "--no-swap" => cfg.swap = false,
            "--bios" => cfg.layout = crate::disk::PartitionScheme::Bios,
            "--efi" => cfg.layout = crate::disk::PartitionScheme::Efi,
            "--ssh" | "--enable-ssh" => cfg.ssh = true,
            // Accepted for compatibility; the version comes from the system.
            "--version" => {
                value()?;
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok(disk)
}

/// --drivers wifi,audio,nvidia | all | none (auto: see parse_install_args)
fn parse_drivers(spec: &str) -> Result<Vec<String>, String> {
    let spec = spec.trim().to_ascii_lowercase();
    let groups: Vec<&str> = crate::install::DRIVER_GROUPS.iter().map(|(g, _)| *g).collect();
    if spec == "all" {
        return Ok(groups.iter().map(|g| g.to_string()).collect());
    }
    let known: Vec<&str> = groups.iter().chain(crate::drivers::DOWNLOADS).copied().collect();
    if spec.is_empty() || spec == "none" {
        return Ok(Vec::new());
    }
    spec.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if known.contains(&s) {
                Ok(s.to_string())
            } else {
                Err(format!("unknown driver '{s}' (use auto, all, none, or some of {})", known.join(", ")))
            }
        })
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
    // (concat! keeps the indentation: a `\` line continuation in a string
    // literal also swallows the next line's leading spaces.)
    print!(
        "{}",
        concat!(
            "zyvon OS installer\n",
            "\n",
            "USAGE:\n",
            "  zyvon-install                     Interactive guided TUI\n",
            "  zyvon-install --disk sda [opts]   Unattended install\n",
            "  sudo pkx -Syu                     update the installed system (everything)\n",
            "\n",
            "OPTIONS:\n",
            "  --disk <disk>        Target disk: sda, /dev/nvme0n1 or /dev/disk/by-id/…\n",
            "  --hostname <name>    Hostname (default: zyvon)\n",
            "  --user <user>        Username  (default: zyvon)\n",
            "  --password <pass>    User password (default: zyvon; with --ssh or on the\n",
            "                       Server edition it must be your own)\n",
            "  --root-password <p>  Root password (default: root login disabled)\n",
            "  --keymap <layout>    Console keymap: et, us, fi, de, … (default: us)\n",
            "  --timezone <tz>      e.g. Europe/Tallinn (default: UTC)\n",
            "  --site <url>         Enrollment server (default: https://zyvon.download)\n",
            "  --swap | --no-swap   Create a swap partition (default: swap on)\n",
            "  --drivers <list>     auto: what this computer needs (default), all, none, or\n",
            "                       names: wifi,bluetooth,audio (on the medium), nvidia,video,\n",
            "                       firmware,printer,vm,… (downloaded: see zyvon-driver check)\n",
            "  --ssh                Enable sshd on the installed system (server-ready)\n",
            "  --efi | --bios       Partition layout (default: detected from how the ISO booted)\n",
            "  --version <ver>      Accepted for compatibility (ignored)\n",
            "  -h, --help           Show this help\n",
        )
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<(Option<String>, Config), String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut cfg = Config::default();
        parse_install_args(&args, &mut cfg).map(|d| (d, cfg))
    }

    #[test]
    fn unattended_options() {
        let (disk, cfg) = parse(&[
            "--disk", "/dev/vda", "--hostname", "web1", "--user", "ops", "--password", "--pw--",
            "--keymap", "ET", "--timezone", "Europe/Tallinn", "--no-swap", "--bios", "--ssh",
            "--drivers", "wifi,audio", "--version", "1.2.3",
        ])
        .unwrap();
        assert_eq!(disk.as_deref(), Some("/dev/vda"));
        assert_eq!((cfg.hostname.as_str(), cfg.username.as_str()), ("web1", "ops"));
        assert_eq!(cfg.password, "--pw--", "a value may start with --");
        assert_eq!(cfg.keymap, "et");
        assert!(!cfg.swap && cfg.ssh);
        assert_eq!(cfg.layout, crate::disk::PartitionScheme::Bios);
        assert_eq!(cfg.drivers, ["wifi", "audio"]);
        // No --disk: the guided installer, preset with the options.
        assert_eq!(parse(&["--hostname", "web1"]).unwrap().0, None);
    }

    #[test]
    fn mistakes_are_errors() {
        assert!(parse(&["--disk", "vda", "--pasword", "x"]).unwrap_err().contains("--pasword"));
        assert!(parse(&["--disk"]).unwrap_err().contains("needs a value"));
        assert!(parse(&["--disk", "vda", "--password"]).unwrap_err().contains("--password"));
        assert!(parse(&["vda"]).unwrap_err().contains("unknown option 'vda'"));
        assert!(parse(&["--drivers", "wifi,blutooth"]).unwrap_err().contains("blutooth"));
        assert_eq!(parse(&["--drivers", "none"]).unwrap().1.drivers, Vec::<String>::new());
        let all = parse(&["--drivers", "all"]).unwrap().1;
        assert!(all.drivers_all && !all.drivers_auto);
        assert_eq!(all.drivers.len(), 3);
        assert_eq!(parse(&["--drivers", "wifi,nvidia"]).unwrap().1.drivers, ["wifi", "nvidia"]);
        assert!(parse(&["--drivers", "auto"]).unwrap().1.drivers_auto);
        assert!(parse(&[]).unwrap().1.drivers_auto);
        assert!(!parse(&["--drivers", "none"]).unwrap().1.drivers_auto);
    }
}
