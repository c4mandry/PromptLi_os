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

## Build

```sh
git checkout 2.x                      # pick the edition
sudo ./build_zyvon.sh              # or: sudo env VERSION=2.3.0 ./build_zyvon.sh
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
normal user, upgrade detection, deb-get and removal. Always use
`tests/safe-chroot.sh` and `tests/safe-rm.sh`; never bind-mount the host
`/dev` into a test root.

`tests/zyvon-driver.sh` and `tests/pacman-wrapper-*.sh` run anywhere, offline.
`tests/zyvon-wifi-hwsim.sh` joins real access points on simulated radios: only in
a throw-away VM.
