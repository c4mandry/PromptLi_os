# zyvon OS

A minimal, server-first Debian 13 (trixie) derivative with **native AUR support**.
No window manager, no desktop: it boots to a plain terminal. Website and downloads:
<https://zyvon.download>.

## Editions and branches

The major version number is the edition. Each edition has its own branch, and
that branch's `VERSION` file says which release it builds.

| Branch | Edition | Shell | Kernel |
|--------|---------|-------|--------|
| `1.x`  | Fun     | bash  | zyvon 7.3.8 (baseline x86-64) |
| `2.x`  | Server  | bash  | Debian stable, sshd ready, no console terminal (foot/cage) |
| `3.x`  | Stable  | bash  | Debian stable, full drivers |
| `4.x`  | Fast    | fish  | zyvon 7.3.8, direct EFI-stub boot (GRUB as fallback) |

`main` is shared development and has no `VERSION` file. Work lands on `main`,
then each edition branch merges `main` and bumps its own `VERSION`.
Versioning: the minor number goes up for a feature or batch of fixes, the patch number for any
bug fix. Releases are tagged `vX.Y.Z`; their ISOs and update payloads are
GitHub release assets.

## AUR on Debian

`pacman` (`tools/pacman-wrapper`) is a native AUR frontend on top of apt:

- `pacman -S <pkg>`: installs the Debian package (Arch names such as `python-foo`
  and `gtk3` are mapped). Otherwise it builds the AUR package with the real
  `makepkg`, after building every AUR dependency it needs first.
- It installs Debian build dependencies, including the `-dev` headers, and an
  equivalent of Arch's `base-devel`.
- Every result is a real `.deb`, with `dpkg-shlibdeps` dependencies,
  Provides/Conflicts, conffiles, and the Arch install scripts plus pacman-hook
  equivalents.
- `pacman -Syu` / `-Sua` upgrade AUR packages that have a newer version
  (`--devel` also rebuilds `-git` packages). `-Ss` and `-Si` search and show
  both Debian and the AUR.
- **yay, paru and `makepkg -si` work unmodified.** A libalpm local database
  mirrors dpkg, and the `zyvon-debian` sync repo exposes every Debian package.

`pkx` (`pkx/`) is the single front door: apt, then the AUR, then deb-get, then
Chaotic-AUR.

### Libraries Debian does not have

Ready-made programs are often built on a newer system than Debian 13, or an
older one. They are not refused for that (`pkx/src/bundle.rs`, `debian.rs`,
`debfile.rs`):

- **Newer libraries** (`libssl.so.4`, Qt 6.10, glibc 2.44) come from Arch's
  repositories, signature checked, and go into the program's own package, in
  `/usr/lib/zyvon-libs/<package>/lib`. Only that program uses them; nothing of
  the system is replaced, and removing the package removes them. They are
  renewed when the program is, not by `apt`.
- **Older libraries** (`libssl1.1`, `libnode72`) are installed from the newest
  older Debian or Ubuntu release that has them, beside the current ones.
  `pkx -Syu` brings their updates.
- The same goes for a downloaded `.deb` (`pkx -U app.deb`) made for another
  release.
- Official Arch packages that Debian lacks (niri, hyprland, ncspot) are
  installed as Arch built them; building from the PKGBUILD is the fallback.
- Still refused, with the reason: parts for other programs that need a newer C
  library, and programs tied to another Python version.

## Drivers and Wi-Fi

`zyvon-driver` (`tools/zyvon-driver`) lists the hardware and what it is missing,
and installs that after asking. The installer's Drivers step uses it too.

- NVIDIA's driver comes from NVIDIA's repositories: branch 620 (open modules)
  for Turing and newer, 580 for Maxwell to Volta; older cards stay on nouveau.
- What the user set is left alone: a driver in use, NVIDIA's `.run` installer, a
  `Driver` line in the X configuration, modules switched off in `modprobe.d`,
  held packages, and `/etc/zyvon/driver.conf` (`GPU=keep`, `GPU=open`, `SKIP="…"`).
- `zyvon-driver rebuild` runs after every zyvon update (`zyvon-migrate`): module
  lists and DKMS modules for the kernels installed. `zyvon-driver.service` starts
  the open driver when a kernel has no NVIDIA module.

`zyvon-wifi` (`tools/zyvon-wifi`) joins Wi-Fi networks with wpa_supplicant and
systemd-networkd, or asks NetworkManager where that runs. When NetworkManager is
installed later (GNOME and KDE bring it), its service first runs `zyvon-wifi
handover`: it gets the saved networks and the card.

`package-fixes` (`tools/zyvon-package-fixes`) puts right what Debian's packages
bring along. apt runs it after every change, `zyvon-migrate` after every boot.

- NetworkManager beside systemd-networkd: two programs for one cable. networkd is
  off from the next start on and comes back when NetworkManager goes. Settings of
  your own in `10-wired.network` (a fixed address, name servers) go along; where
  it does not know one of them, it changes nothing.
- Mistakes in packages' files that Debian has corrected only in later versions.

## Boot

`zyvon-qr` (`zyvon-qr/`) paints the boot screen: black, the logo, and a QR code
with the errors and warnings of this boot as plain text.

- It starts in the initramfs (`tools/initramfs/`), draws into the framebuffer or
  the PC's old text mode, and goes when the login is there. Nothing waits for it.
- `zyvon-qr -t`, `-l` and `-o ID` show the code of any boot again, `-y` the text,
  `-Y` writes the logs to files.
- What healthy PCs log as errors, too, does not count as one (`notes.rs`: mistakes
  in the firmware that the kernel works around, greetings of drivers). `-y` lists
  it last, as notes.
- `zyvon-recovery` (`tools/zyvon-recovery`) asks for the account's password and
  restarts into the recovery screen (`zyvon-qr/src/recovery.rs`): repair, another
  kernel or system, a command line. The same screen opens by itself after a boot
  that nobody could use (`health.rs`).
- GRUB shows no menu and takes no key. It counts the starts that did not reach
  the login (`zyvon_fails` in `grubenv`): the third one takes the kernel before
  the newest, or the start files (initramfs) from before the last update, and
  opens the recovery screen. Only after that the menu comes.
- Nobody has to press a key for that: a kernel that crashes restarts the PC after
  30 seconds (`panic=30`), and the recovery screen in the initramfs after 60 where
  a restart is the best choice. On a PC with UEFI the next QR code names the crash.
- A new initramfs is used only when it is complete (`tools/initramfs/check`; on a
  full disk mkinitramfs leaves parts out without a word). The one that has started
  the PC stays beside it as `initrd.img-*.bak`, for GRUB's `11_zyvon_before`.
- A full disk is the first error in the code: `health.rs` looks at it before
  anything else. Then the boots are kept in `/run` until there is room.
- Secure Boot: editions 2 and 3 start with it, their kernel has Debian's
  signature. The zyvon kernel of 1 and 4 has none, and GRUB refuses it: the image
  and an installed system then say so and open the PC's settings (Esc), or start
  a signed kernel where one is installed.
- The fallback loader (`\EFI\BOOT\BOOTX64.EFI`) starts zyvon after the firmware
  has lost its boot entries, in a BIOS update say. Some firmware (American
  Megatrends) shows it as one more system to choose: there it goes.
  `EFI_FALLBACK=keep` keeps it, and from the live USB `sudo zyvon-boot-tune efi
  --repair` gives a PC its entry back.
- `zyvon-boot-tune` sets this up on an installed system, with a small initramfs,
  read-ahead for hard disks (`ahead.rs`) and services that can wait.
  `/etc/zyvon/boot.conf` switches the parts off. On edition 4 `zyvon-boot` starts
  the kernel straight from the firmware.

## Build

```sh
git checkout 2.x                      # pick the edition
tools/build-programs.sh               # pkx, zyvon-install, zyvon-qr (Rust)
sudo ./build_zyvon.sh                 # or: sudo env VERSION=2.3.0 ./build_zyvon.sh
```

Output goes to `ZYVON_OUTPUT_DIR` (default `~/zyvon-os-output`). The
build refuses to write into `output/`, which is the live website directory:
stage into `/var/tmp/output*` and copy the release in afterwards. Editions 1 and 4
bundle `output/kernel/linux-image-7.3.8-zyvon_7.3.8-2_amd64.deb` unless
`ZYVON_KERNEL_DEB` is set (`ZYVON_KERNEL_DEB=` builds them with Debian's kernel).

## Test

```sh
sudo sh tests/edition-pkg-test.sh /path/zyvon-os-X.Y.Z-amd64.iso /var/tmp/edtest
```

This extracts the ISO's root filesystem and runs a PASS/FAIL package matrix in
a chroot. The matrix covers Debian installs, Arch-name mapping, an AUR
dependency chain, a C++ build that needs headers, a `-git` package, yay as a
normal user, upgrade detection, deb-get, libraries Debian lacks and removal. Always use
`tests/safe-chroot.sh` and `tests/safe-rm.sh`; never bind-mount the host
`/dev` into a test root.

`tests/zyvon-driver.sh` and `tests/pacman-wrapper-*.sh` run anywhere, offline.
`tests/zyvon-wifi-hwsim.sh` joins real access points on simulated radios: only in
a throw-away VM.
