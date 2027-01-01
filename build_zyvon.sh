#!/bin/bash
# ================================================================
#  zyvon OS — Native x86_64 Builder
#  Run this on a Debian/Ubuntu x86_64 machine.
#  All QEMU workarounds removed since we are native.
# ================================================================
set -euo pipefail

# Versioning: major is set by hand and is the EDITION — 1 = Fun (bash, the
# zyvon kernel), 2 = Server (bash, Debian kernel, sshd, no console terminal),
# 3 = Stable (bash, Debian kernel, all drivers), 4 = Fast (fish, the zyvon
# kernel, direct EFI-stub boot). Minor counts features/big changes; patch
# counts every bug fix, however small.
# VERSION: env wins; otherwise the VERSION file of the checked-out edition
# branch (1.x … 4.x each carry one). main has none on purpose.
if [ -z "${VERSION:-}" ] && [ -f "$(dirname "$0")/VERSION" ]; then
    VERSION=$(tr -d ' \n' < "$(dirname "$0")/VERSION")
fi
if [ -z "${VERSION:-}" ]; then
    echo "error: set VERSION=<edition>.<minor>.<patch> or build from an edition branch (1.x, 2.x, 3.x, 4.x)" >&2
    exit 2
fi
# The major number is the edition and only 1-4 exist; the version also names
# the build dir that is wiped below. Anything else (5.0.0, 1.42, a stray
# space or slash) would build a mislabelled image or touch the wrong path.
if ! [[ "$VERSION" =~ ^[1-4]\.[0-9]+\.[0-9]+([-+~][0-9A-Za-z.]+)?$ ]]; then
    echo "error: VERSION=$VERSION: use <edition>.<minor>.<patch> with edition 1-4 (e.g. 1.42.1)" >&2
    exit 2
fi
EDITION="${VERSION%%.*}"
case "$EDITION" in
    2) EDITION_NAME="Server" ;;
    3) EDITION_NAME="Stable" ;;
    4) EDITION_NAME="Fast" ;;
    *) EDITION_NAME="Fun" ;;
esac
# Default interactive shell per edition (4 wants fish; 1/2/3 use bash with
# the zyvon config — it is part of every Debian system, so it costs no
# space, and starts in ~15 ms. Edition 2 used dash, which has no line
# editing: arrow keys printed ^[[A instead of moving through history).
case "$EDITION" in
    4) DEFAULT_SHELL=/usr/bin/fish ;;
    *) DEFAULT_SHELL=/bin/bash ;;
esac
ISO_NAME="zyvon-os-${VERSION}-amd64"
# Editions 1 (Fun) and 4 (Fast) ship the zyvon 7.x kernel: default to the
# prebuilt .deb in output/kernel/ unless ZYVON_KERNEL_DEB is set (set it
# to "" to build with Debian's kernel instead).
if [ -z "${ZYVON_KERNEL_DEB+set}" ]; then
    case "$EDITION" in
        1|4)
            # The baseline (-march=x86-64) build; other .debs there are older
            # or CPU-specific experiments.
            _kdeb="$(dirname "$0")/output/kernel/${ZYVON_KERNEL_DEB_NAME:-linux-image-7.3.8-zyvon_7.3.8-2_amd64.deb}"
            if [ ! -f "$_kdeb" ]; then
                # Going on would quietly give this edition Debian's kernel.
                echo "error: edition $EDITION ships the zyvon kernel, but $_kdeb is missing." >&2
                echo "       Set ZYVON_KERNEL_DEB=/path/to/linux-image-*-zyvon_*.deb," >&2
                echo "       or ZYVON_KERNEL_DEB= to build with Debian's kernel." >&2
                exit 2
            fi
            ZYVON_KERNEL_DEB=$(cd "$(dirname "$_kdeb")" && pwd)/$(basename "$_kdeb")
            echo "[i] edition $EDITION: using the zyvon kernel $(basename "$_kdeb")" ;;
    esac
fi
# Set to 1 when ZYVON_KERNEL_DEB bundles a custom kernel — the update
# payload then also ships /boot + /lib/modules so pacman -Syu upgrades it.
ZYVON_KERNEL_SHIPPED=0

echo "================================================"
echo "  zyvon OS — Native x86_64 ISO Builder"
echo "================================================"
echo ""
echo "This script will:"
echo "  1. Install build dependencies (live-build etc.)"
echo "  2. Build a custom, minimal Debian live ISO (edition ${EDITION}: ${EDITION_NAME}; no WM/DE):"
echo "     - locakHost web server (terminal: just type 'locakhost')"
echo "     - Rust TUI installer (zyvon-install); updates via pkx -Syu / pacman -Syu"
echo "     - pkx: one package installer for apt + AUR (ships in every edition)"
echo "  3. Output: zyvon-os-${VERSION}-amd64.iso"
echo ""

# NOTE: /tmp on this host is a tmpfs mounted with 'nodev', which breaks
# device-node creation inside the chroot (debootstrap/dpkg need /dev/null,
# /dev/pts, etc.). Build under a real filesystem (/ is ext4) instead.
BUILD_DIR="/var/tmp/zyvon-build-${VERSION}"
OUTPUT_DIR="${ZYVON_OUTPUT_DIR:-$HOME/zyvon-os-output}"
# Absolute: the build cd's into BUILD_DIR before it writes the ISO here.
OUTPUT_DIR=$(realpath -m -s -- "$OUTPUT_DIR")

# Safety: the script does `rm -rf "$OUTPUT_DIR"` at start. Refuse to run
# when OUTPUT_DIR points at the directory the live website serves (its
# latest.json + ISOs would be wiped mid-serve). Builds stage elsewhere and
# are copied in by hand when they pass.
case "$OUTPUT_DIR" in
    */PromptLi_os/output|*/PromptLi_os/output/)
        echo "ERROR: OUTPUT_DIR=$OUTPUT_DIR is the live-served directory." >&2
        echo "       The build wipes its output dir — use a staging dir" >&2
        echo "       (e.g. ZYVON_OUTPUT_DIR=/var/tmp/outputXXXX)." >&2
        exit 1
        ;;
esac

# Absolute path of this repo — captured BEFORE any `cd` so the build can
# find sibling sources (the Rust installer binary) from anywhere.
SCRIPT_DIR_REPO="$(cd "$(dirname "$0")" && pwd)"

# The same wipe must never hit a directory that holds anything else: a
# top-level dir, or one that is (or contains) a home, this repo or its
# output/ (kernel .debs; the live site on the main checkout), the build dir,
# or an input of this build.
_out=$(realpath -m -- "$OUTPUT_DIR")
if [ "$(dirname "$_out")" = / ]; then
    echo "ERROR: OUTPUT_DIR=$OUTPUT_DIR is a top-level directory; the build wipes it." >&2
    exit 1
fi
_sudo_home=$(getent passwd "${SUDO_USER:-}" 2>/dev/null | cut -d: -f6 || true)
for _keep in "$HOME" "$_sudo_home" "$SCRIPT_DIR_REPO/output" "$BUILD_DIR" "${ZYVON_KERNEL_DEB:-}" \
             "${ZYVON_INSTALLER_BIN:-}" "${ZYVON_PKX_BIN:-}" "${ZYVON_QR_BIN:-}"; do
    [ -n "$_keep" ] || continue
    case "$(realpath -m -- "$_keep")/" in
        "$_out"/*)
            echo "ERROR: OUTPUT_DIR=$OUTPUT_DIR holds $_keep; the build wipes it." >&2
            echo "       Use a staging dir (e.g. ZYVON_OUTPUT_DIR=/var/tmp/output-$EDITION)." >&2
            exit 1 ;;
    esac
done

# ── Check that we are on x86_64 ──────────────────────────
ARCH=$(uname -m)
if [ "$ARCH" != "x86_64" ]; then
    echo "ERROR: This builder requires an x86_64 machine (detected: $ARCH)"
    exit 1
fi

# ── Install dependencies ─────────────────────────────────
echo "[*] Installing build dependencies..."
sudo apt-get update -qq
sudo apt-get install -y --no-install-recommends \
    live-build live-boot live-config live-tools \
    debootstrap \
    xorriso isolinux syslinux-common syslinux-efi \
    squashfs-tools rsync dosfstools mtools cpio \
    gzip xz-utils wget curl git ca-certificates

# ── Clean build dir ──────────────────────────────────────
# If a previous build was interrupted, the chroot may still have /proc,
# /sys, /dev/pts mounted inside it; rm -rf would fail on those (and set -e
# would abort the whole build), so lazy-unmount them first.
for m in "$BUILD_DIR/chroot/dev/pts" "$BUILD_DIR/chroot/proc" "$BUILD_DIR/chroot/sys" "$BUILD_DIR/chroot/dev"; do
    if mountpoint -q "$m" 2>/dev/null; then
        echo "[!] Unmounting leftover mount from an interrupted build: $m"
        sudo umount -l "$m" 2>/dev/null || true
    fi
done
# Never delete across a live mount (the 2026-12-06 /dev incident): anything
# still mounted below the build dir after the lazy unmounts aborts the build.
if findmnt -rn -o TARGET 2>/dev/null | grep -q "^$BUILD_DIR/"; then
    echo "ERROR: mounts remain under $BUILD_DIR — refusing to delete it:" >&2
    findmnt -rn -o TARGET | grep "^$BUILD_DIR/" >&2
    exit 1
fi
rm -rf --one-file-system "$BUILD_DIR" "$OUTPUT_DIR"
# Plain mkdir, not -p: /var/tmp is writable by every user, and one who
# re-creates the directory right after the rm would own the build (or the
# output, before it is published). mkdir fails if anything is there.
mkdir -p "$(dirname "$BUILD_DIR")" "$(dirname "$OUTPUT_DIR")"
for d in "$BUILD_DIR" "$OUTPUT_DIR"; do
    mkdir -m 755 "$d" || { echo "ERROR: $d still exists after rm -rf — refusing to build in it." >&2; exit 1; }
done
cd "$BUILD_DIR"

echo "[*] Configuring live-build..."

# Configure
# (Error-Mode: without it a build goes on when a package list cannot be
# fetched, and makes an image without Debian's security updates.)
lb config noauto \
    --apt-options "--yes -o Acquire::Retries=5 -o APT::Update::Error-Mode=any" \
    --architecture amd64 \
    --distribution trixie \
    --archive-areas "main contrib non-free non-free-firmware" \
    --bootappend-live "boot=live quiet" \
    --debian-installer none \
    --iso-application "zyvon OS" \
    --iso-publisher "zyvon" \
    --iso-volume "zyvon OS ${VERSION}" \
    --linux-flavours amd64 \
    --firmware-chroot false \
    --memtest none \
    --binary-images iso-hybrid

# ── Firmware: as new as the hardware ────────────────────
# Debian 13's own is from April 2025: Wi-Fi, network and graphics chips
# from after that did not start (MediaTek MT7902/MT7927, Realtek RTL8127,
# Intel Panther Lake, …). backports has Debian's current files.
mkdir -p config/archives
echo "deb http://deb.debian.org/debian trixie-backports main contrib non-free non-free-firmware" \
    > config/archives/zyvon-backports.list.chroot
# The files for NVIDIA cards (nouveau) are 65 MB more there. zyvon's kernel
# needs them: an RTX 50 card has no others, and its driver gave up at every
# start. Debian's kernel knows neither these cards nor the new files, so the
# editions with it keep the small ones. (Of two entries that fit a package,
# apt takes the first: this one has to be above "firmware-*".)
PREF=config/archives/zyvon-backports.pref.chroot
: > $PREF
[ -n "${ZYVON_KERNEL_DEB:-}" ] || cat >> $PREF << 'X'
Package: firmware-nvidia-*
Pin: release n=trixie-backports
Pin-Priority: 50

X
cat >> $PREF << 'X'
Package: firmware-*
Pin: release n=trixie-backports
Pin-Priority: 990
X

# Intel's sound firmware is from January 2025 in both: a laptop with a later
# processor had no sound and logged errors at every start, and many of 2024 and
# 2025 missed the description of their speakers. This one package comes from
# Debian's next release, and nothing else does.
echo "deb http://deb.debian.org/debian forky non-free-firmware" > config/archives/zyvon-sound.list.chroot
sed 's/Pin-Priority: 100$/Pin-Priority: 990/' "$SCRIPT_DIR_REPO/tools/drivers/zyvon-sound.pref" \
    > config/archives/zyvon-sound.pref.chroot

# ── Bootloader: no menu, zyvon branding ───────────────
# Override the live-build templates so the ISO boots straight into
# zyvon OS with zero delay — no "Debian GNU/Linux … Live system /
# fail-safe / Utilities" menu on either BIOS (isolinux) or UEFI (GRUB).
echo "[*] Customizing bootloader (no menu, zyvon branding)..."
mkdir -p config/bootloaders/isolinux config/bootloaders/syslinux_common config/bootloaders/grub-pc

# Both loaders clear the screen: it stays black until the boot screen comes
# (in a file for isolinux, a form feed does that).
printf '\f' > config/bootloaders/isolinux/black.msg
cat > config/bootloaders/isolinux/isolinux.cfg << 'X'
default live
prompt 0
timeout 0
display black.msg

include live.cfg
X

cat > config/bootloaders/syslinux_common/live.cfg.in << X
label live
	menu label ^zyvon OS ${VERSION}
	menu default
	linux @LINUX@
	initrd @INITRD@
	append @APPEND_LIVE@

label live-failsafe
	menu label zyvon OS ${VERSION} (fail-safe mode)
	linux @LINUX@
	initrd @INITRD@
	append @APPEND_LIVE_FAILSAFE@
X

# Where Secure Boot is on, GRUB refuses a kernel without a signature (zyvon's
# own, in editions 1 and 4): then the screen says so and what to do, instead
# of a menu in which nothing works.
cat > config/bootloaders/grub-pc/grub.cfg << X
set default=0
set timeout=0

menuentry "zyvon OS ${VERSION}" {
	clear
	if linux @KERNEL_LIVE@ @APPEND_LIVE@; then
		initrd @INITRD_LIVE@
	else
		echo
		clear
		echo
		if [ "\${lockdown}" = "y" ]; then
			echo "  zyvon OS does not start: Secure Boot is switched on in this PC."
			echo
			echo "  Secure Boot only lets Linux start that has Microsoft's signature, and"
			echo "  the kernel of zyvon's ${EDITION_NAME} edition has none. Switch Secure Boot off in"
			echo "  the PC's settings (often under Boot or Security), save, and start from"
			echo "  this stick again. The Server and Stable editions start with it on."
			echo
			echo "  Press Esc: the PC's settings open."
			sleep --interruptible 86400
			fwsetup
		else
			echo "  This stick cannot be read to the end. Write the image to it again, or"
			echo "  to another one."
			echo
			echo "  Press Esc: the PC starts again."
			sleep --interruptible 86400
		fi
		reboot
	fi
}
X

cat > config/bootloaders/grub-pc/config.cfg << 'X'
set default=0
set timeout=0
X

# ── Package list (per edition) ────────────────────────────
echo "[*] Setting package list (edition $EDITION: $EDITION_NAME)..."

# Core packages EVERY edition gets: base system, boot, initramfs, console,
# disk tooling, bootloader, AUR support (pacman/makedeb toolchain — the one
# thing zyvon never ships without), networking basics, and sshd (a
# server-first distro must be reachable).
PKG_BASE="linux-image-amd64 live-boot live-tools
systemd-sysv systemd-resolved systemd-timesyncd sudo adduser openssh-server
initramfs-tools busybox kmod e2fsprogs pciutils usbutils kbd console-setup
iproute2 curl wget git ca-certificates less rsync vim htop unzip jq
parted fdisk util-linux dosfstools squashfs-tools gdisk cryptsetup
grub-pc-bin grub-efi-amd64 grub-efi-amd64-bin efibootmgr os-prober
pacman-package-manager gnupg
build-essential binutils fakeroot file gettext gawk libarchive-tools lsb-release zstd
libssl-dev pkgconf libalpm-dev libarchive-dev libcurl4-openssl-dev libgpgme-dev
rustup intel-microcode amd64-microcode firmware-linux-free
systemd-zram-generator earlyoom"

# Firmware for the hardware of ordinary PCs, laptops and servers, in every
# edition: a network card that needs a file cannot download that file.
# (live-build's own choice, every firmware package there is, also had
# 270 MB for data centre switches, smart NICs and an old NVIDIA server
# driver.)
PKG_FIRMWARE="firmware-misc-nonfree firmware-amd-graphics firmware-intel-graphics
firmware-nvidia-graphics firmware-intel-misc firmware-intel-sound firmware-sof-signed
firmware-cirrus firmware-iwlwifi firmware-realtek firmware-atheros firmware-ath9k-htc
firmware-carl9170 firmware-brcm80211 firmware-mediatek firmware-libertas
firmware-ti-connectivity firmware-zd1211 firmware-b43-installer
firmware-b43legacy-installer bluez-firmware firmware-bnx2 firmware-bnx2x
firmware-qlogic firmware-cavium firmware-netxen firmware-myricom firmware-ast
firmware-siano wireless-regdb"

# Hardware video decoding for Intel and AMD graphics (the Mesa that comes
# with cage has 3D and Vulkan). NVIDIA's driver is downloaded, by the
# installer or zyvon-driver: 300 MB that only its owners need.
PKG_VIDEO="libva-drm2 libva-x11-2 mesa-va-drivers intel-media-va-driver-non-free
i965-va-driver-shaders"

# The console terminal (zyvon-term): foot, full screen in cage, with a
# real font, colour emoji, true colour and scrollback — opened on request
# (`zyvon-term`); a console login is the plain TTY. cage brings Mesa (the
# GPU drivers X and Wayland use, too). Editions 1, 3 and 4; the Server
# edition keeps the plain console only.
# fontconfig (fc-cache): the font cache, so foot does not scan every font
# at each start; listed so the build's final autoremove keeps it.
PKG_TERM="cage foot fontconfig fonts-jetbrains-mono fonts-noto-color-emoji"

case "$EDITION" in
    2)
        # Server: bash (with line editing + history), sshd, server
        # essentials only. NO zsh, NO fastfetch/fzf/ripgrep stack, NO
        # python, NO wifi/audio/bluetooth tools. gpm stays:
        # a mouse on the console (select + paste) costs ~200 KB.
        PKG_EXTRA="gpm"
        ;;
    4)
        # Fast: fish + the fun tools, lean drivers (keep firmware + wifi
        # minimal). The fast boot comes from the boot profile in the hook
        # below and zyvon-boot (direct EFI boot); zyvon-fast is NOT applied.
        PKG_EXTRA="fish fastfetch fzf eza bat ripgrep fd-find zoxide btop tmux
gpm p7zip-full $PKG_TERM
wpasupplicant iw wireless-tools
bluez pipewire pipewire-pulse wireplumber alsa-utils $PKG_VIDEO"
        ;;
    *)
        # 1 (fun) and 3 (stable user): bash + the modern tool stack + the
        # full driver groups + firmware; 3 also adds tablet helpers.
        PKG_EXTRA="bash-completion
fastfetch fzf eza bat ripgrep fd-find zoxide btop tmux gpm p7zip-full $PKG_TERM
wpasupplicant iw wireless-tools
bluez pipewire pipewire-pulse wireplumber alsa-utils $PKG_VIDEO
python3 python3-pip python3-venv"
        if [ "$EDITION" = 3 ]; then
            PKG_EXTRA="$PKG_EXTRA libwacom9"
        fi
        ;;
esac

{
    echo "# zyvon OS ${VERSION} (${EDITION_NAME} edition) — no WM, no DE, no Xorg."
    echo "$PKG_BASE"
    echo "$PKG_FIRMWARE"
    echo "$PKG_EXTRA"
} > config/package-lists/zyvon.list.chroot

# ── Create project files ─────────────────────────────────
echo "[*] Creating zyvon project files..."

PROJECT_DIR="$BUILD_DIR/zyvon-project"
mkdir -p "$PROJECT_DIR"/tools

# No GUI assistant: zyvon OS is terminal-first and minimal.


# --- locakHost ---
cat > "$PROJECT_DIR/tools/locakhost.py" << 'PYEOF'
#!/usr/bin/env python3
# locakHost by c4mandry — local web server for testing (CLI edition).
import argparse, http.server, os, socketserver

class SPAHandler(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        p = self.translate_path(self.path)
        if not os.path.exists(p) and "." not in os.path.basename(self.path):
            self.path = "/index.html"
        return super().do_GET()

def main():
    ap = argparse.ArgumentParser(prog="locakhost", description="Serve a folder over HTTP (SPA-friendly).")
    ap.add_argument("folder", nargs="?", default=".", help="folder to serve (default: .)")
    ap.add_argument("-p", "--port", type=int, default=8080, help="port (default: 8080)")
    ap.add_argument("--spa", action="store_true", help="rewrite missing paths to /index.html")
    a = ap.parse_args()
    folder = os.path.abspath(a.folder)
    handler = SPAHandler if a.spa else http.server.SimpleHTTPRequestHandler
    socketserver.TCPServer.allow_reuse_address = True
    httpd = socketserver.TCPServer(("0.0.0.0", a.port), lambda *x, **k: handler(*x, directory=folder, **k))
    print(f"Serving {folder} at http://localhost:{a.port}")
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        httpd.server_close()

if __name__ == "__main__":
    main()
PYEOF

# ── Copy files into the live-build includes tree ────────
echo "[*] Copying files into chroot..."

INCLUDES="$BUILD_DIR/config/includes.chroot"
rm -rf "$INCLUDES"
mkdir -p "$INCLUDES"

# /opt/zyvon (no GUI assets — zyvon OS has no desktop environment)
if [ "$EDITION" != 2 ]; then
    # locakhost needs python3, which the Server edition deliberately
    # ships without — skip it there.
    mkdir -p "$INCLUDES/opt/zyvon"/tools
    cp "$PROJECT_DIR/tools/locakhost.py" "$INCLUDES/opt/zyvon/tools/"
fi

# CLI wrappers: type 'zyvon' or 'locakhost' in terminal
mkdir -p "$INCLUDES/usr/local/bin"
cat > "$INCLUDES/usr/local/bin/zyvon" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon"
#!/bin/sh
# Quick pointer to the zyvon tooling.
echo "zyvon OS — packages: pkx install <pkg> (apt + AUR); updates: pkx -Syu (or pacman -Syu)"
X
if [ "$EDITION" != 2 ]; then
cat > "$INCLUDES/usr/local/bin/locakhost" << 'X'; chmod +x "$INCLUDES/usr/local/bin/locakhost"
#!/bin/sh
exec python3 /opt/zyvon/tools/locakhost.py "$@"
X
fi

# ── zyvon-fast / zyvon-norm: bloat mode switch ──────
# FAST mode strips almost everything non-essential (python tools, the
# fzf/eza/bat stack, docs, extra packages) but ALWAYS keeps AUR support
# (pacman/makedeb/mist), the installer/updater, and networking. The login
# shell stays what the edition ships (bash / fish);
# systemd stays as PID1 (removing it wholesale would break login/network),
# but its optional timers/services are masked for a faster, lighter boot.
# NORM mode restores everything — packages from the internet, tools
# from the live ISO or a fresh ISO download from the website.
cat > "$INCLUDES/usr/local/bin/zyvon-fast" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-fast"
#!/bin/sh
# zyvon OS — FAST mode: remove almost everything non-essential.
# Keeps: kernel, bootloader, pacman/AUR (makedeb, mist), installer/updater,
# networking, fastfetch, the login shell.
set -eu
case "${1:-}" in
    '') ;;
    -h|--help)
        echo "Usage: zyvon-fast"
        echo "FAST mode: removes the python tools, fzf, eza, bat, ripgrep, fd, zoxide,"
        echo "btop, tmux, htop, man pages and docs, and masks optional timers."
        echo "pacman/AUR, the installer, networking and your shell stay."
        echo "zyvon-norm brings everything back."
        exit 0 ;;
    *) echo "zyvon-fast: unknown argument: $1 (zyvon-fast --help)" >&2; exit 2 ;;
esac
[ "$(id -u)" = 0 ] || exec sudo -E "$0" "$@"

if [ -e /etc/zyvon/fast ]; then
    echo "Already in FAST mode. Restore with: zyvon-norm"
    exit 0
fi

echo "zyvon OS → FAST mode (removing python tools, docs ...)"

# AUR support + installer must never be removed by the purge/autoremove.
# (pkx lives in /usr/local/bin — a plain file, never touched by apt purge.)
apt-mark manual pacman-package-manager makedeb makedeb-beta mist build-essential gnupg \
    fakeroot file gettext gawk libarchive-tools lsb-release zstd \
    squashfs-tools rsync curl 2>/dev/null || true

# 1. Purge heavy/optional packages.
apt-get purge -y -qq \
    zsh zsh-common zsh-autosuggestions zsh-syntax-highlighting \
    fzf eza bat ripgrep fd-find zoxide btop tmux \
    python3 python3-minimal python3-pip python3-venv python3-yaml python3-requests \
    man-db manpages unzip p7zip-full htop 2>/dev/null || true
# (The DejaVu fonts stay: fontconfig needs one of them, and purging them
# would take fontconfig and with it foot, the console terminal, along.)
apt-get autoremove -y --purge -qq 2>/dev/null || true
apt-get clean -qq 2>/dev/null || true

# 2. Remove the python-based extras (and leftovers of older releases).
rm -rf /opt/zyvon/tools /opt/zyvon/zyvon-wallpaper.py
rm -rf /usr/share/oh-my-zsh /usr/local/bin/starship
rm -f /usr/local/bin/zyvon /usr/local/bin/locakhost
rm -f /etc/skel/.fbtermrc /root/.fbtermrc 2>/dev/null

# 3. Accounts still on zsh (machines from before 1.40) → bash. usermod,
#    NOT chsh: once zsh is purged it vanishes from /etc/shells, and PAM's
#    pam_shells then rejects chsh with "Authentication failure".
awk -F: '$7 ~ /zsh$/ {print $1}' /etc/passwd | while read -r u; do
    usermod -s /bin/bash "$u" 2>/dev/null || true
done
sed -i 's|^SHELL=.*zsh$|SHELL=/bin/bash|' /etc/default/useradd 2>/dev/null || true

# 4. Mask optional systemd units (faster boot, less idle RAM).
# NOTE: wpa_supplicant.service is NOT masked here — wifi drivers can be
# selected at install time and must keep working in FAST mode.
for unit in apt-daily.timer apt-daily-upgrade.timer man-db.timer \
            systemd-tmpfiles-clean.timer e2scrub_all.timer e2scrub_reap.service \
            ModemManager.service; do
    ln -sf /dev/null "/etc/systemd/system/$unit"
done
# Wifi selected at install time → undo the base image's wpa mask.
if dpkg -s wpasupplicant >/dev/null 2>&1; then
    rm -f /etc/systemd/system/wpa_supplicant.service
fi
# Six consoles as in the image; tty1 gets Debian's own agetty (the
# zyvon-getty drop-in goes; zyvon-norm puts it back).
mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=6\n' > /etc/systemd/logind.conf.d/zyvon.conf
rm -rf /etc/systemd/system/getty@tty1.service.d
# Tighter journald caps.
mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nRuntimeMaxUse=4M\nRuntimeMaxFileSize=2M\nSystemMaxUse=16M\n' > /etc/systemd/journald.conf.d/zyvon.conf

# 5. Record the mode so fastfetch shows it (via os-release PRETTY_NAME).
# Idempotent, and repairs any previously-broken (duplicated) suffix state.
for KEY in PRETTY_NAME VERSION; do
    BASE=$(sed -n -E "s/^${KEY}=\"([^\"]*)\".*/\\1/p" /etc/os-release)
    BASE=${BASE%% fast}; BASE=${BASE%% norm}
    sed -i -E "s|^${KEY}=.*$|${KEY}=\"${BASE} fast\"|" /etc/os-release
done
touch /etc/zyvon/fast
rm -f /etc/zyvon/norm

echo ""
echo "FAST mode active: python tools and docs removed, optional timers masked;"
echo "pacman/AUR kept. Reboot for full effect. Restore with: zyvon-norm"
X

cat > "$INCLUDES/usr/local/bin/zyvon-norm" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-norm"
#!/bin/sh
# zyvon OS — NORM mode: restore everything zyvon-fast removed.
# Packages come from the internet (apt); tools come from the live
# ISO when booted from it, otherwise a fresh ISO is downloaded from the
# website.
set -eu
case "${1:-}" in
    '') ;;
    -h|--help)
        echo "Usage: zyvon-norm"
        echo "NORM mode: puts back what zyvon-fast removed (packages from the"
        echo "internet, zyvon tools from the live ISO or a fresh ISO download)."
        exit 0 ;;
    *) echo "zyvon-norm: unknown argument: $1 (zyvon-norm --help)" >&2; exit 2 ;;
esac
[ "$(id -u)" = 0 ] || exec sudo -E "$0" "$@"

if [ ! -e /etc/zyvon/fast ]; then
    echo "Already in NORM mode."
    exit 0
fi

echo "zyvon OS → NORM mode (restoring tools ...)"

# 1. Reinstall packages from the internet.
apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    bash-completion fzf eza bat ripgrep fd-find zoxide btop tmux \
    fonts-dejavu-core fonts-dejavu-mono \
    python3 python3-pip python3-venv python3-yaml python3-requests \
    man-db manpages unzip p7zip-full htop 2>/dev/null || true

# 2. Restore tools: live ISO first, else download the ISO.
SQS=""
[ -f /run/live/medium/live/filesystem.squashfs ] && SQS=/run/live/medium/live/filesystem.squashfs
W=""
if [ -z "$SQS" ]; then
    # A private work dir: under a fixed name in /var/tmp any local user
    # could put their own ISO first, and it was mounted and unpacked over /.
    W=$(mktemp -d /var/tmp/zyvon-norm.XXXXXX)
    trap 'umount "$W/mnt" 2>/dev/null; rm -rf "$W"' EXIT
    ISO="$W/zyvon.iso"
    MNT="$W/mnt"
    echo "Downloading zyvon OS ISO to restore tools ..."
    # This machine's own edition — never another edition's ISO.
    ED=$(sed -n 's/^VARIANT_ID=edition-//p' /etc/os-release 2>/dev/null)
    URL="https://zyvon.download/api/os/iso?edition=${ED:-1}"
    # Only a download that succeeded is used.
    if curl -fL --retry 2 -o "$ISO" "$URL" || wget -O "$ISO" "$URL"; then
        mkdir -p "$MNT"
        mount -o loop,ro "$ISO" "$MNT" 2>/dev/null || true
        [ -f "$MNT/live/filesystem.squashfs" ] && SQS="$MNT/live/filesystem.squashfs"
    fi
fi
if [ -n "$SQS" ]; then
    unsquashfs -f -no-progress -d / "$SQS" \
        opt/zyvon/tools \
        usr/local/bin/locakhost usr/local/bin/zyvon \
        usr/local/bin/zyvon-term usr/local/bin/zyvon-kb 2>/dev/null || true
    chmod +x /usr/local/bin/locakhost \
        /usr/local/bin/zyvon /usr/local/bin/zyvon-term \
        /usr/local/bin/zyvon-kb 2>/dev/null || true
fi
if [ -n "$W" ]; then
    umount "$W/mnt" 2>/dev/null || true
    rm -rf "$W"
fi

# 3. The login shell is never changed here (bash on 1/2/3, fish on 4 —
#    FAST mode leaves it alone too).

# 4. Re-enable the units FAST masked (apt timers come back; the build's own
#    masks — ModemManager, wpa_supplicant, cron, e2scrub — stay; weekly
#    SSD TRIM stays on, 15 min after boot at the earliest).
for unit in apt-daily.timer apt-daily-upgrade.timer; do
    rm -f "/etc/systemd/system/$unit"
done
# Re-apply the build's default mask set so a man-db/etc. reinstall cannot
# enable timers that zyvon keeps masked (also silences the
# deb-systemd-helper "preset failed" noise during the installs above).
for unit in systemd-networkd-wait-online.service NetworkManager-wait-online.service \
            ModemManager.service man-db.timer cron.service \
            wpa_supplicant.service e2scrub_all.timer e2scrub_reap.service \
            systemd-tmpfiles-clean.timer; do
    ln -sf /dev/null "/etc/systemd/system/$unit"
done
# Wifi selected at install time → undo the base image's wpa mask.
if dpkg -s wpasupplicant >/dev/null 2>&1; then
    rm -f /etc/systemd/system/wpa_supplicant.service
fi
mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=6\n' > /etc/systemd/logind.conf.d/zyvon.conf
mkdir -p /etc/systemd/system/getty@tty1.service.d
cat > /etc/systemd/system/getty@tty1.service.d/zyvon-getty.conf << 'DROP'
[Service]
ExecStart=
ExecStart=-/usr/local/bin/zyvon-getty %I
DROP
mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nRuntimeMaxUse=16M\nRuntimeMaxFileSize=8M\nSystemMaxUse=64M\n' > /etc/systemd/journald.conf.d/zyvon.conf

# 5. Mode marker + os-release (idempotent; repairs broken suffixes).
rm -f /etc/zyvon/fast
touch /etc/zyvon/norm
for KEY in PRETTY_NAME VERSION; do
    BASE=$(sed -n -E "s/^${KEY}=\"([^\"]*)\".*/\\1/p" /etc/os-release)
    BASE=${BASE%% fast}; BASE=${BASE%% norm}
    sed -i -E "s|^${KEY}=.*$|${KEY}=\"${BASE} norm\"|" /etc/os-release
done

echo ""
echo "NORM mode restored: tools back, apt timers on."
echo "fastfetch now shows '(norm)'. Reboot for full effect."
X

# pacman: translation wrapper — Debian packages via apt, AUR packages built
# with the real makepkg (and converted to .deb). The wrapper lives in
# tools/pacman-wrapper so it can be syntax-checked and tested on its own.
install -m 0755 "$SCRIPT_DIR_REPO/tools/pacman-wrapper" "$INCLUDES/usr/local/bin/pacman"
# zyvon-session: start graphical sessions from the console, and (run by
# pkx / pacman after installs) add the X server + helpers a WM needs.
install -m 0755 "$SCRIPT_DIR_REPO/tools/zyvon-session" "$INCLUDES/usr/local/bin/zyvon-session"

# ── Rust installer + updater ────────────────────────────────
# The installer is built from zyvon-installer/ (Cargo) and installed as:
#   /usr/local/bin/zyvon-install   (TUI installer)
#   /usr/local/bin/zyvon-update    (hardlink/copy — dispatches via argv[0])
#
# Source: prefer the newest of (repo-root checked binary, cargo release
# build); allow explicit override via env. Choosing the stale of the two
# would silently ship an old installer — use mtime to pick.
INSTALLER_SRC="${ZYVON_INSTALLER_BIN:-$SCRIPT_DIR_REPO/zyvon-install}"
CARGO_INSTALLER="$SCRIPT_DIR_REPO/zyvon-installer/target/release/zyvon-install"
if [ -f "$CARGO_INSTALLER" ] && { [ ! -f "$INSTALLER_SRC" ] || [ "$CARGO_INSTALLER" -nt "$INSTALLER_SRC" ]; }; then
    INSTALLER_SRC="$CARGO_INSTALLER"
fi
if [ -f "$INSTALLER_SRC" ]; then
    cp "$INSTALLER_SRC" "$INCLUDES/usr/local/bin/zyvon-install"
    cp "$INSTALLER_SRC" "$INCLUDES/usr/local/bin/zyvon-update"
    chmod +x "$INCLUDES/usr/local/bin/zyvon-install" "$INCLUDES/usr/local/bin/zyvon-update"
    echo "[✓] Bundled Rust installer from $INSTALLER_SRC"
else
    # Every image and update payload needs it (the payload tar would fail
    # only after the whole ISO is built).
    echo "ERROR: installer binary not found at $INSTALLER_SRC (run tools/build-programs.sh first)" >&2
    exit 1
fi

# ── pkx: one fast package installer (apt + AUR + more) ──────
# Ships in EVERY edition as /usr/local/bin/pkx. Built from pkx/ (Cargo).
PKX_SRC="${ZYVON_PKX_BIN:-$SCRIPT_DIR_REPO/pkx/target/release/pkx}"
if [ -f "$PKX_SRC" ]; then
    cp "$PKX_SRC" "$INCLUDES/usr/local/bin/pkx"
    chmod +x "$INCLUDES/usr/local/bin/pkx"
    echo "[✓] Bundled pkx package installer from $PKX_SRC"
else
    echo "ERROR: pkx binary not found at $PKX_SRC (run tools/build-programs.sh first)" >&2
    exit 1
fi

# ── sshd: create missing host keys right before it starts ──
# Debian's ssh.service runs `sshd -t` first, which fails with "no hostkeys
# available" on an image without keys; the keygen units it relies on are
# gated on first boot and never fire here. Ships to installed systems via
# the update payload (all editions).
mkdir -p "$INCLUDES/etc/systemd/system/ssh.service.d"
cat > "$INCLUDES/etc/systemd/system/ssh.service.d/zyvon-hostkeys.conf" << 'X'
[Service]
ExecStartPre=
ExecStartPre=/usr/bin/ssh-keygen -A
ExecStartPre=/usr/sbin/sshd -t
X

# ── sshd on the live ISO: no password logins for the live account ──
# Its password (zyvon) is published and it is in sudo: with sshd running
# (Debian enables it in every edition), anyone on the network could log in
# and become root. Live session only: the installer deletes this file, and
# the update payload never carries it.
mkdir -p "$INCLUDES/etc/ssh/sshd_config.d"
cat > "$INCLUDES/etc/ssh/sshd_config.d/zyvon-live.conf" << 'X'
# zyvon OS live session only (the installer deletes this file).
# The live account's password is published, so sshd takes no password for
# it. To log in over SSH: set your own with passwd, delete this file, then
# run: sudo systemctl reload ssh
Match User zyvon
    PasswordAuthentication no
    KbdInteractiveAuthentication no
X

# ── Fast boot on installed systems (every edition) ──
# zyvon-boot-tune: small initramfs (no GPU/WiFi firmware), no GRUB menu or
# wait, the EFI partition mounted on use, no boot-time jobs, one firmware
# entry "zyvon OS". The installer runs it; its timer (30 s after boot)
# finishes machines that were updated, and keeps the firmware entries tidy.
install -D -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-boot-tune" "$INCLUDES/usr/local/sbin/zyvon-boot-tune"
mkdir -p "$INCLUDES/etc/systemd/system/timers.target.wants"
for u in zyvon-boot-tune.service zyvon-boot-tune.timer; do
    install -D -m 644 "$SCRIPT_DIR_REPO/tools/systemd/$u" "$INCLUDES/etc/systemd/system/$u"
done
ln -sf /etc/systemd/system/zyvon-boot-tune.timer \
    "$INCLUDES/etc/systemd/system/timers.target.wants/zyvon-boot-tune.timer"
# systemd starts everything at the same time, on all processor cores, with one
# exception: after five changes of the mount table it starts no other mount
# until the second is over. /tmp and binfmt_misc, and with them the whole rest
# of the boot, stood still that long, once or twice at every start. Ten
# changes in a fifth of a second still keep a flood of mounts in check.
mkdir -p "$INCLUDES/etc/systemd/system.conf.d"
cat > "$INCLUDES/etc/systemd/system.conf.d/zyvon-boot.conf" << 'X'
# zyvon OS: mounts do not hold up the boot
[Manager]
ManagerEnvironment=SYSTEMD_DEFAULT_MOUNT_RATE_LIMIT_INTERVAL_SEC=200ms SYSTEMD_DEFAULT_MOUNT_RATE_LIMIT_BURST=10
X

# ── The boot screen (every edition) ──
# zyvon-qr: black, the logo and a QR code with the errors and warnings of
# the boot instead of the log; afterwards the command shows them again. It is
# also the recovery screen, which comes when a boot went wrong or when the
# user asks for it (zyvon-recovery, with the account's password): the only
# place left to choose how the PC starts.
QR_SRC="${ZYVON_QR_BIN:-$SCRIPT_DIR_REPO/zyvon-qr/target/x86_64-unknown-linux-gnu/release/zyvon-qr}"
if [ ! -x "$QR_SRC" ]; then
    echo "ERROR: $QR_SRC missing (run tools/build-programs.sh first)" >&2
    exit 1
fi
install -D -m 755 "$QR_SRC" "$INCLUDES/usr/local/bin/zyvon-qr"
install -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-recovery" "$INCLUDES/usr/local/bin/zyvon-recovery"
install -D -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-repair" "$INCLUDES/usr/local/lib/zyvon/repair"
install -D -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-package-fixes" "$INCLUDES/usr/local/lib/zyvon/package-fixes"
# zyvon-boot-tune puts these into the initramfs of an installed system.
for f in hook init-top init-bottom panic check; do
    install -D -m 755 "$SCRIPT_DIR_REPO/tools/initramfs/$f" "$INCLUDES/usr/local/lib/zyvon/initramfs/$f"
done
for u in zyvon-bootscreen zyvon-bootscreen-end zyvon-recovery; do
    install -D -m 644 "$SCRIPT_DIR_REPO/tools/systemd/$u.service" "$INCLUDES/etc/systemd/system/$u.service"
done
mkdir -p "$INCLUDES/etc/systemd/system/sysinit.target.wants" "$INCLUDES/etc/systemd/system/multi-user.target.wants"
ln -sf /etc/systemd/system/zyvon-bootscreen.service \
    "$INCLUDES/etc/systemd/system/sysinit.target.wants/zyvon-bootscreen.service"
ln -sf /etc/systemd/system/zyvon-bootscreen-end.service \
    "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvon-bootscreen-end.service"
for u in emergency.service:emergency rescue.service:rescue plymouth-start.service:plymouth getty@tty1.service:getty-tty1 \
    duxdm.service:duxdm; do
    install -D -m 644 "$SCRIPT_DIR_REPO/tools/systemd/${u#*:}-zyvon.conf" \
        "$INCLUDES/etc/systemd/system/${u%%:*}.d/zyvon-screen.conf"
done
echo "[✓] Boot screen + recovery screen ($("$QR_SRC" -V))"

# ── Drivers (every edition) ──
# zyvon-driver looks at the hardware and installs what is missing; the
# installer uses it too. Its timer only runs after an installation without
# internet, its service only where kernel modules are built (NVIDIA).
install -D -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-driver" "$INCLUDES/usr/local/bin/zyvon-driver"
install -D -m 755 "$SCRIPT_DIR_REPO/tools/prime-run" "$INCLUDES/usr/local/bin/prime-run"
# zyvon-wifi: join a Wi-Fi network from a list (wpa_supplicant + networkd,
# both in the image). Before, Wi-Fi needed NetworkManager, and that needed a
# cable to be downloaded.
install -D -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-wifi" "$INCLUDES/usr/local/bin/zyvon-wifi"
mkdir -p "$INCLUDES/usr/share/zyvon/drivers" "$INCLUDES/etc/apt/sources.list.d" \
    "$INCLUDES/etc/systemd/system/multi-user.target.wants"
install -m 644 "$SCRIPT_DIR_REPO"/tools/drivers/* "$INCLUDES/usr/share/zyvon/drivers/"
# The firmware came from backports: its updates do too.
install -m 644 "$SCRIPT_DIR_REPO/tools/drivers/zyvon-backports.sources" "$INCLUDES/etc/apt/sources.list.d/"
for u in zyvon-driver.service zyvon-driver-pending.service zyvon-driver-pending.timer; do
    install -m 644 "$SCRIPT_DIR_REPO/tools/systemd/$u" "$INCLUDES/etc/systemd/system/$u"
done
install -D -m 644 "$SCRIPT_DIR_REPO/tools/dkms-zyvon.conf" "$INCLUDES/etc/dkms/framework.conf.d/zyvon.conf"
# A fast screen runs at its full rate in every session, also from a login screen.
install -D -m 644 "$SCRIPT_DIR_REPO/tools/Xsession-refresh" "$INCLUDES/etc/X11/Xsession.d/38zyvon-refresh"
install -D -m 644 "$SCRIPT_DIR_REPO/tools/systemd/NetworkManager-zyvon-wifi.conf" \
    "$INCLUDES/etc/systemd/system/NetworkManager.service.d/zyvon-wifi.conf"
ln -sf /etc/systemd/system/zyvon-driver.service \
    "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvon-driver.service"
ln -sf /etc/systemd/system/zyvon-driver-pending.timer \
    "$INCLUDES/etc/systemd/system/timers.target.wants/zyvon-driver-pending.timer"

# ── Edition 4 (Fast): boot straight into zyvon, no bootloader in the way ──
# UEFI firmware starts the kernel directly (EFI stub, trial-booted once
# before it becomes the default); GRUB, without a menu, stays as the way
# back. See tools/zyvon-boot.
if [ "$EDITION" = 4 ]; then
    install -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-boot" "$INCLUDES/usr/local/bin/zyvon-boot"
    mkdir -p "$INCLUDES/etc/kernel/postinst.d" "$INCLUDES/etc/initramfs/post-update.d"
    install -m 644 "$SCRIPT_DIR_REPO/tools/systemd/zyvon-boot-sync.service" "$INCLUDES/etc/systemd/system/zyvon-boot-sync.service"
    install -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-boot-kernel-hook" "$INCLUDES/etc/kernel/postinst.d/zz-zyvon-boot"
    install -m 755 "$SCRIPT_DIR_REPO/tools/zyvon-boot-kernel-hook" "$INCLUDES/etc/initramfs/post-update.d/zz-zyvon-boot"
    echo "[✓] Edition 4 direct boot ($(sh "$SCRIPT_DIR_REPO/tools/zyvon-boot" -V))"
fi

# ── Vendored packages (makedeb .deb for AUR support) ────
if [ -d "$SCRIPT_DIR_REPO/vendor" ]; then
    mkdir -p "$INCLUDES/opt/zyvon/vendor"
    cp -r "$SCRIPT_DIR_REPO/vendor/." "$INCLUDES/opt/zyvon/vendor/"
    echo "[✓] Bundled vendor/ (makedeb etc.)"
fi

# ── Optional custom performance kernel (kernel/build_kernel.sh) ──
# Opt-in: ZYVON_KERNEL_DEB=/path/linux-image-*-zyvon_*.deb
# The chroot hook installs it and drops Debian's kernel so the ISO ships
# exactly one kernel (the custom one).
if [ -n "${ZYVON_KERNEL_DEB:-}" ]; then
    if [ ! -f "$ZYVON_KERNEL_DEB" ]; then
        echo "error: ZYVON_KERNEL_DEB not found: $ZYVON_KERNEL_DEB" >&2
        exit 1
    fi
    mkdir -p "$INCLUDES/opt/zyvon/vendor"
    cp "$ZYVON_KERNEL_DEB" "$INCLUDES/opt/zyvon/vendor/zyvon-kernel.deb"
    # Its headers (60 MB): without them no driver can be built for this
    # kernel (NVIDIA, any DKMS module), and no archive has them.
    ZYVON_HEADERS_DEB="$(dirname "$ZYVON_KERNEL_DEB")/$(basename "$ZYVON_KERNEL_DEB" | sed 's/^linux-image-/linux-headers-/')"
    if [ ! -f "$ZYVON_HEADERS_DEB" ]; then
        echo "error: the kernel's headers are missing: $ZYVON_HEADERS_DEB (kernel/build_kernel.sh makes both)" >&2
        exit 1
    fi
    cp "$ZYVON_HEADERS_DEB" "$INCLUDES/opt/zyvon/vendor/zyvon-headers.deb"
    ZYVON_KERNEL_SHIPPED=1
    echo "[✓] Custom kernel bundled: $(basename "$ZYVON_KERNEL_DEB")"
fi

# ── OS identity: zyvon OS, not "Debian" ────────────────
mkdir -p "$INCLUDES/etc" "$INCLUDES/usr/lib"
cat > "$INCLUDES/etc/os-release" << X
PRETTY_NAME="zyvon OS ${VERSION} (${EDITION_NAME})"
NAME="zyvon OS"
VERSION_ID="${VERSION}"
VERSION="${VERSION} (${EDITION_NAME})"
VERSION_CODENAME=l1-433
ID=zyvon
ID_LIKE=debian
VARIANT="${EDITION_NAME}"
VARIANT_ID=edition-${EDITION}
HOME_URL="https://zyvon.download"
SUPPORT_URL="https://zyvon.download/info"
BUG_REPORT_URL="https://github.com/c4mandry/PromptLi_os/issues"
DOCUMENTATION_URL="https://zyvon.download/info"
VENDOR_NAME="zyvon"
VENDOR_URL="https://zyvon.download"
LOGO=zyvon
ANSI_COLOR="38;2;215;10;83"
X
# /usr/lib/os-release is the fallback copy readers try when /etc has none;
# point it at ours. (It was mkdir'ed before, so every image had a
# directory there with the link inside it.)
ln -sfn ../../etc/os-release "$INCLUDES/usr/lib/os-release"

# Everything else that names the system: lsb_release/screenfetch-style
# tools (/etc/lsb-release), remote logins (/etc/issue.net) and dpkg's
# vendor (dpkg-vendor --query Vendor = zyvon; Parent: Debian keeps
# Debian's build flags and policies for every package build, AUR included).
cat > "$INCLUDES/etc/lsb-release" << X
DISTRIB_ID=zyvon
DISTRIB_RELEASE=${VERSION}
DISTRIB_CODENAME=l1-433
DISTRIB_DESCRIPTION="zyvon OS ${VERSION} (${EDITION_NAME})"
X
echo "zyvon OS ${VERSION} (${EDITION_NAME})" > "$INCLUDES/etc/issue.net"
mkdir -p "$INCLUDES/etc/dpkg/origins"
cat > "$INCLUDES/etc/dpkg/origins/zyvon" << 'X'
Vendor: zyvon
Vendor-URL: https://zyvon.download
Bugs: https://github.com/c4mandry/PromptLi_os/issues
Parent: Debian
X
ln -sf zyvon "$INCLUDES/etc/dpkg/origins/default"

# ── Branding guard: Debian's base-files rewrites /etc/os-release back to
# "Debian GNU/Linux 13" on every apt upgrade. Keep a pristine zyvon copy
# and restore it whenever the ID check fails (apt hook + boot-time oneshot).
mkdir -p "$INCLUDES/etc/zyvon" "$INCLUDES/etc/apt/apt.conf.d" \
         "$INCLUDES/usr/lib/systemd/system" "$INCLUDES/etc/systemd/system/multi-user.target.wants"
cp "$INCLUDES/etc/os-release" "$INCLUDES/etc/zyvon/zyvon-os-release"
cat > "$INCLUDES/usr/local/bin/zyvon-os-release-restore" << 'X'
#!/bin/sh
# Re-assert zyvon branding if something replaced /etc/os-release
# (Debian's base-files package does exactly that on apt upgrades).
# Keeps any fast/norm mode marker the user has set.
# dpkg vendor: base-files may point origins/default back at debian.
if [ -f /etc/dpkg/origins/zyvon ] && [ "$(readlink /etc/dpkg/origins/default)" != zyvon ]; then
    ln -sf zyvon /etc/dpkg/origins/default
fi
if grep -q '^ID=zyvon$' /etc/os-release 2>/dev/null; then
    exit 0
fi
mode=""
[ -e /etc/zyvon/fast ] && mode=" fast"
[ -e /etc/zyvon/norm ] && mode=" norm"
cp /etc/zyvon/zyvon-os-release /etc/os-release
if [ -n "$mode" ]; then
    sed -i -E "s/^(PRETTY_NAME|VERSION)=\"([^\"]*)\"/\1=\"\2${mode}\"/" /etc/os-release
fi
X
chmod +x "$INCLUDES/usr/local/bin/zyvon-os-release-restore"
cat > "$INCLUDES/etc/apt/apt.conf.d/99zyvon-os-release" << 'X'
DPkg::Post-Invoke {"/usr/local/bin/zyvon-os-release-restore || true"; "/usr/local/lib/zyvon/package-fixes || true";};
X
cat > "$INCLUDES/usr/lib/systemd/system/zyvon-os-release.service" << 'X'
[Unit]
Description=Restore zyvon OS branding in /etc/os-release
After=local-fs.target
Before=systemd-user-sessions.service getty.target
ConditionPathExists=/etc/zyvon/zyvon-os-release

[Service]
Type=oneshot
ExecStart=/usr/local/bin/zyvon-os-release-restore

[Install]
WantedBy=multi-user.target
X
ln -sf /usr/lib/systemd/system/zyvon-os-release.service \
       "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvon-os-release.service"

# ── Console login notice (MOTD + /etc/issue) ─────────────
SHELL_NAME=$(basename "$DEFAULT_SHELL")
mkdir -p "$INCLUDES/etc"
# The login tips used to be /etc/motd (always shown, no way to hide them).
# They are now /etc/zyvon/tips, printed by the autostart (20-tips.sh) after
# the logo — `zyvon-tips off` hides them for one user, `sudo zyvon-tips off
# --all` for everyone. /etc/motd stays empty so login prints nothing twice.
: > "$INCLUDES/etc/motd"
mkdir -p "$INCLUDES/etc/zyvon"
cat > "$INCLUDES/etc/zyvon/tips" << X

  zyvon OS ${VERSION} (${EDITION_NAME})

  Packages:   pkx install pkg    (apt + AUR in one command)
  Search:     pkx search pkg     Update:  pkx -Syu
  Installer:  zyvon-install      Shell:   ${SHELL_NAME}
  Drivers:    zyvon-driver       Wi-Fi:   zyvon-wifi
  Mouse:      zyvon-mouse        Docs:    https://zyvon.download

  Hide these tips: zyvon-tips off      Hide the logo: zyvon-logo off

X
# Export the version for the Rust installer/updater (reads ZYVON_VERSION).
mkdir -p "$INCLUDES/etc/profile.d"
printf 'export ZYVON_VERSION=%s\n' "$VERSION" > "$INCLUDES/etc/profile.d/zyvon-version.sh"
# Admin tools on the PATH for every shell (bash included in FAST mode),
# Arch-style: /usr/sbin and friends are part of the normal user PATH.
cat > "$INCLUDES/etc/profile.d/zyvon-path.sh" << 'X'
case ":$PATH:" in
    *:/usr/local/sbin:*) ;;
    *) PATH="/usr/local/sbin:/usr/sbin:/sbin:$PATH" ;;
esac
export PATH
X
# Every edition has only the built-in C.UTF-8 locale (none is generated).
# SSH hands the client's own LANG/LC_* on (sshd AcceptEnv), and a locale
# this machine does not have drops every program to plain ASCII: letters
# like õ ä ж λ come out as ? or \303\265. Swap those for C.UTF-8. Only
# shell builtins: no process is started (bash startup stays fast). fish
# (edition 4) does the same in /etc/fish/conf.d/zyvon.fish.
cat > "$INCLUDES/etc/profile.d/zyvon-locale.sh" << 'X'
# zyvon OS — keep text UTF-8, so every letter shows (also over SSH).
for __zl in LANG LC_ALL LC_CTYPE LC_MESSAGES LC_COLLATE LC_NUMERIC LC_TIME \
            LC_MONETARY LC_PAPER LC_NAME LC_ADDRESS LC_TELEPHONE \
            LC_MEASUREMENT LC_IDENTIFICATION; do
    eval "__zv=\${$__zl-}"
    case "$__zv" in
        C.UTF-8|C.utf8|C|POSIX) continue ;;
        "") [ "$__zl" = LANG ] || continue ;;
        *)
            # Installed: a compiled locale dir, or locale-gen's archive.
            [ -e /usr/lib/locale/locale-archive ] && continue
            [ -d "/usr/lib/locale/$__zv" ] && continue
            [ -d "/usr/lib/locale/${__zv%%.*}.utf8" ] && continue ;;
    esac
    if [ "$__zl" = LANG ]; then export LANG=C.UTF-8; else unset "$__zl"; fi
done
unset __zl __zv
X
cat > "$INCLUDES/etc/issue" << 'X'
\S{PRETTY_NAME} \n \l

X

# ── zyvon-v: every zyvon component and its version, one command ──
cat > "$INCLUDES/usr/local/bin/zyvon-v" << 'X'
#!/bin/sh
# zyvon-v — show every zyvon OS component and its version.
. /etc/os-release 2>/dev/null

printf 'zyvon OS %s\n' "${PRETTY_NAME:-unknown}"
printf '  OS       : %s (%s)\n' "${VERSION_ID:-unknown}" "${VARIANT:-unknown}"
printf '  Codename : %s\n' "${VERSION_CODENAME:-unknown}"
printf '  Kernel   : %s\n' "$(uname -r)"
printf '  pkx      : %s\n' "$(pkx --version 2>/dev/null || echo 'not installed')"
if command -v pacman >/dev/null 2>&1; then
    printf '  pacman   : %s\n' "$(pacman -V 2>/dev/null | head -1)"
else
    printf '  pacman   : not installed\n'
fi
printf '  installer: zyvon-install %s\n' "${VERSION_ID:-unknown}"
if command -v duxdm >/dev/null 2>&1; then
    DUX=$(duxdm --version 2>/dev/null | head -1)
    printf '  duxdm    : %s\n' "${DUX:-unknown}"
else
    printf '  duxdm    : not installed\n'
fi
_sh=$(getent passwd "${SUDO_USER:-$(id -un)}" | cut -d: -f7)
case "$_sh" in
    */fish) printf '  shell    : %s\n' "$(fish --version 2>/dev/null)" ;;
    */bash) printf '  shell    : bash %s\n' "$(bash -c 'echo ${BASH_VERSION%%(*}' 2>/dev/null)" ;;
    *)      printf '  shell    : %s\n' "${_sh##*/}" ;;
esac
X
chmod +x "$INCLUDES/usr/local/bin/zyvon-v"

# ── Bootloader identity on installed systems ─────────────
# A literal GRUB_DISTRIBUTOR (not Debian's os-release subshell) so
# update-grub never produces a "Debian GNU/Linux" menu title, and a
# patched 10_linux (see the customize hook) drops the " GNU/Linux"
# suffix from menu entries: the installed menu reads
# "zyvon OS, with Linux <version>".
# No menu, no wait and no key that opens one: the PC starts zyvon, and
# zyvon-recovery is the way to start something else. When Linux did not come
# up twice in a row, the kernel before it starts with the recovery screen
# (/etc/grub.d/02_zyvon_bootcheck, zyvon-boot-tune). Text console: no
# graphics mode switch before Linux starts (the installer adds the serial
# terminal where the machine has a serial port).
mkdir -p "$INCLUDES/etc/default"
cat > "$INCLUDES/etc/default/grub" << 'X'
# zyvon OS GRUB defaults. `zyvon-recovery` opens the recovery screen (other
# kernels, other systems, repair); `sudo zyvon-boot-tune menu-next` shows
# GRUB's own menu on the next boot.
GRUB_DEFAULT=0
GRUB_TIMEOUT=0
GRUB_TIMEOUT_STYLE=menu
GRUB_DISTRIBUTOR="zyvon OS"
GRUB_CMDLINE_LINUX_DEFAULT="quiet loglevel=3 panic=30"
GRUB_CMDLINE_LINUX=""
GRUB_TERMINAL=console
X

# ── Kernel/network hardening + latency tuning (sysctl) ────
# Applied on both the live system and every installed system. Values follow
# the kernel self-protection project (KSPP) recommendations plus BBR/zswap
# tuning. See kernel/SECURITY-AUDIT.md.
mkdir -p "$INCLUDES/etc/sysctl.d"
cat > "$INCLUDES/etc/sysctl.d/90-zyvon.conf" << 'X'
# ── Kernel hardening ──
kernel.kptr_restrict = 2
kernel.dmesg_restrict = 1
kernel.unprivileged_bpf_disabled = 1
kernel.yama.ptrace_scope = 1
kernel.perf_event_paranoid = 3
net.core.bpf_jit_harden = 2
fs.protected_hardlinks = 1
fs.protected_symlinks = 1
fs.protected_fifos = 2
fs.protected_regular = 2

# ── Network hardening ──
net.ipv4.conf.all.rp_filter = 1
net.ipv4.conf.default.rp_filter = 1
net.ipv4.conf.all.accept_source_route = 0
net.ipv4.conf.all.accept_redirects = 0
net.ipv4.conf.all.send_redirects = 0
net.ipv4.conf.default.accept_redirects = 0
net.ipv4.conf.default.send_redirects = 0
net.ipv4.tcp_syncookies = 1

# ── Latency / throughput (BBR pacing) + memory ──
net.core.default_qdisc = fq
vm.swappiness = 100
# Swap is zram (compressed RAM, /etc/systemd/zram-generator.conf) first:
# read single pages back, no readahead.
vm.page-cluster = 0

# ── Terminals: no keystroke injection (TIOCSTI) ──
# sudo runs commands straight on the terminal (/etc/sudoers.d/zyvon-tty);
# the attack sudo's own pty guarded against is closed here instead.
# ("-": kernels without the switch skip it quietly.)
-dev.tty.legacy_tiocsti = 0

# ── Console: only critical kernel messages on the screen ──
# (warnings like systemd-ssh-generator's used to print into the middle of
#  the login prompt and of command output; they stay in dmesg/journal)
kernel.printk = 3 4 1 3
X

# ── No errors at boot where nothing is wrong ──
# bubblewrap (Flatpak, GNOME and KDE bring it) sets a switch that only
# Debian's kernels have; with zyvon's kernel that was an error at every boot.
# This file has the name of the package's own and so takes its place.
cat > "$INCLUDES/etc/sysctl.d/50-bubblewrap.conf" << 'X'
# zyvon OS: instead of bubblewrap's own file. Debian's kernels have this
# switch, zyvon's does without it: the "-" says that both are fine.
-kernel.unprivileged_userns_clone = 1
X
# bluez's unit asks for another mode of /etc/bluetooth than its package gives.
mkdir -p "$INCLUDES/etc/systemd/system/bluetooth.service.d"
cat > "$INCLUDES/etc/systemd/system/bluetooth.service.d/zyvon.conf" << 'X'
[Service]
# zyvon: the mode that /etc/bluetooth has (systemd warned about another one)
ConfigurationDirectoryMode=0755
X
# systemd offers SSH to the host of a virtual machine and to containers, even
# where SSH is off, and reports an error in every machine without that line.
mkdir -p "$INCLUDES/etc/systemd/system-generators"
ln -sfn /dev/null "$INCLUDES/etc/systemd/system-generators/systemd-ssh-generator"

# ── Memory: compressed swap in RAM, and no freezes when it runs out ──
# zram: memory that programs hold but do not touch shrinks to about a third
# (zstd), long before anything goes to a disk swap partition (that one has a
# lower priority). earlyoom: when free RAM and free swap both run low it
# ends the biggest process (a browser tab, a compiler) at once, instead of
# the system crawling for minutes. MGLRU keeps the last second's working
# set in RAM, so the kernel never thrashes either.
mkdir -p "$INCLUDES/etc/systemd/system/earlyoom.service.d" "$INCLUDES/etc/tmpfiles.d"
cat > "$INCLUDES/etc/systemd/zram-generator.conf" << 'X'
# zyvon OS: a compressed swap device in RAM (zram, zstd). See zram-generator.conf(5).
[zram0]
zram-size = min(ram, 8192)
compression-algorithm = zstd
swap-priority = 100
X
cat > "$INCLUDES/etc/systemd/system/earlyoom.service.d/zyvon.conf" << 'X'
[Service]
# zyvon: at 4 % free RAM, end the biggest process (browsers and compilers
# first) instead of letting the system freeze. Never systemd, a login, SSH,
# sudo or the display. Free swap does not count (-s 100): zram and the disk
# swap partition together are several times the RAM, so "10 % swap free"
# came only after minutes of swapping to disk; until then the kernel
# thrashed (logins and SSH frozen for 20-40 s, journald killed by its
# watchdog). zram still takes what it can compress: RAM only runs below
# 4 % once that is no longer enough.
ExecStart=
ExecStart=/usr/bin/earlyoom -r 0 -m 4 -s 100 --avoid "^(systemd.*|sshd.*|login|agetty|sudo|Xorg|Xwayland|cage|foot|duxdm|dbus-broker.*|zyvon-.*)$$" --prefer "^(Web Content|Isolated Web Co|chromium|chrome|firefox.*|electron|node|rustc|cc1plus|java)$$"
X
cat > "$INCLUDES/etc/tmpfiles.d/zyvon-memory.conf" << 'X'
# zyvon OS: zram already compresses swapped memory; zswap in front of it
# would compress everything twice.
w- /sys/module/zswap/parameters/enabled - - - - N
# MGLRU: what was used in the last second stays in RAM. When even that does
# not fit, the kernel ends a process instead of thrashing.
w- /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 1000
X

# ── PC speaker: one driver, no fake sound card ──
# The PC speaker has two drivers that register under the same name:
# pcspkr (the console beep) and snd_pcsp (an ALSA "sound card" that only
# beeps, and can end up as the default card). udev loads both, the second
# fails with "Driver 'pcspkr' is already registered" at every boot.
mkdir -p "$INCLUDES/etc/modprobe.d"
cat > "$INCLUDES/etc/modprobe.d/zyvon-pcspkr.conf" << 'X'
# zyvon OS: the PC speaker keeps its plain beep driver (pcspkr); the ALSA
# one registers under the same name and only fails ("already registered").
blacklist snd_pcsp
X

# ── sudo: commands run on your own terminal ──
# Since sudo 1.9.14 (use_pty) every command runs in a pseudo-terminal of
# sudo's own, with the real terminal switched to raw mode meanwhile. All
# that reaches the screen past that pty — output sent into a pipe first, a
# background job — then has no carriage returns: every line starts where
# the last one ended (the "staircase" an AUR build's errors turned into).
mkdir -p "$INCLUDES/etc/sudoers.d"
cat > "$INCLUDES/etc/sudoers.d/zyvon-tty" << 'X'
# zyvon OS: sudo runs commands as root directly on your terminal, not in a
# pty of its own (with one, lines printed around it lose their carriage
# returns and drift right). Keystroke injection (TIOCSTI), the attack that
# pty guards against, is off in the kernel: /etc/sysctl.d/90-zyvon.conf.
# Only for root: a command run as another, less trusted user (sudo -u) keeps
# sudo's pty, so it cannot keep your terminal open after it ends.
Defaults>root !use_pty
X
chmod 440 "$INCLUDES/etc/sudoers.d/zyvon-tty"

# ── SSH: one agent per user, a key's passphrase asked once ──
# openssh-client's systemd user socket (ssh-agent.socket) gives every user
# one agent at $XDG_RUNTIME_DIR/openssh_agent, but only systemd's own
# environment knew about it: console logins, display-manager sessions and
# their terminals had no SSH_AUTH_SOCK, so every ssh/git asked for the
# key's passphrase again. Now every login points at that agent, and ssh
# adds a key to it the first time it is used (AddKeysToAgent).
mkdir -p "$INCLUDES/etc/profile.d" "$INCLUDES/etc/ssh/ssh_config.d"
cat > "$INCLUDES/etc/profile.d/zyvon-ssh-agent.sh" << 'X'
# zyvon OS: the user's SSH agent (systemd ssh-agent.socket) for every login,
# so a key's passphrase is asked once, not in every terminal. A forwarded
# agent (ssh -A) or one set up by the session is kept.
if [ -z "${SSH_AUTH_SOCK:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ] && [ -S "$XDG_RUNTIME_DIR/openssh_agent" ]; then
    SSH_AUTH_SOCK="$XDG_RUNTIME_DIR/openssh_agent"
    export SSH_AUTH_SOCK
fi
X
cat > "$INCLUDES/etc/ssh/ssh_config.d/zyvon.conf" << 'X'
# zyvon OS: a key unlocked once goes into your SSH agent, so its passphrase
# is not asked again until you log out (see /etc/profile.d/zyvon-ssh-agent.sh).
AddKeysToAgent yes
X

# ── zyvon-migrate: bring older installs in line with this release ──
# Runs after every update (zyvon-update) and at every boot
# (zyvon-migrate.service), so machines updated by an OLDER updater get the
# same result after their reboot. Idempotent; steps a user may undo on
# purpose later (login shell, logo) run once and leave a marker in
# /var/lib/zyvon/migrate/.
mkdir -p "$INCLUDES/usr/local/sbin"
cat > "$INCLUDES/usr/local/sbin/zyvon-migrate" << 'X'; chmod 755 "$INCLUDES/usr/local/sbin/zyvon-migrate"
#!/bin/sh
# zyvon-migrate — move a machine installed from an older zyvon / zyvun /
# promptLi release to the current names and defaults. Safe to run again.
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH
case "${1:-}" in
    '') ;;
    -h|--help)
        echo "Usage: zyvon-migrate"
        echo "Brings a machine installed from an older release in line with this one"
        echo "(names, settings, services). pkx -Syu and every boot run it; running it"
        echo "again is safe."
        exit 0 ;;
    *) echo "zyvon-migrate: unknown argument: $1 (zyvon-migrate --help)" >&2; exit 2 ;;
esac
[ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
M=/var/lib/zyvon/migrate
mkdir -p "$M" /etc/zyvon /var/lib/zyvon
say() { echo "zyvon-migrate: $*"; }
# In a chroot (build/test tools), never touch the HOST: the running
# hostname and systemd belong to the machine outside.
IN_CHROOT=0
systemd-detect-virt --quiet --chroot 2>/dev/null && IN_CHROOT=1
ED=$(sed -n 's/^VARIANT_ID=edition-//p' /etc/zyvon/zyvon-os-release 2>/dev/null | head -1)
[ -n "$ED" ] || ED=$(sed -n 's/^VARIANT_ID=edition-//p' /etc/os-release 2>/dev/null | head -1)
SYSTEMD_CHANGED=0

# Real user homes (root + regular accounts), from /etc/passwd.
homes() {
    awk -F: '($3 == 0 || ($3 >= 1000 && $3 < 65534)) && $6 != "" && $6 != "/" && $6 != "/nonexistent" {print $1 ":" $6}' /etc/passwd
}
# as_owner HOME CMD...: run CMD as the owner of HOME (root only in /root).
# Root never writes into a user's home itself: it would follow any symlink
# the user left there (to /etc/shadow, /etc/profile.d, ...).
as_owner() {
    _h=$1; shift
    _u=$(stat -c %u "$_h" 2>/dev/null) || return 1
    _g=$(stat -c %g "$_h") || return 1
    if [ "$_u" = 0 ]; then
        [ "$_h" = /root ] || return 1
        "$@"
    else
        setpriv --reuid="$_u" --regid="$_g" --clear-groups -- "$@"
    fi
}

# At boot this runs before the login prompt. Steps 1-3 search /etc,
# /usr/local and every home (half a second on a real disk): at boot they
# run only when this script changed since the last boot that ran them.
# After an update everything runs.
STAMP=$(cksum < "$0" 2>/dev/null | cut -d' ' -f1)
QUICK=0
if [ "${ZYVON_MIGRATE_BOOT:-0}" = 1 ] && [ -n "$STAMP" ] && \
   [ "$(cat "$M/boot-stamp" 2>/dev/null)" = "$STAMP" ]; then
    QUICK=1
fi
DEFERRED=0

if [ "$QUICK" = 0 ]; then

# ── 1. Old command names inside config files ──────────────────
# promptli-update / zyvun-getty / /opt/zyvun/... -> the zyvon names. Only
# command names and the /etc, /opt, /usr/local/bin and /usr/local/sbin paths
# are rewritten — never anything else (a home called /home/zyvun stays as it
# is). sbin too: step 3 renames /usr/local/sbin/promptli-* as well, and a
# unit still calling the old name fails with 203/EXEC.
CMDS='install|update|v|term|kb|fast|norm|getty|os-release-restore|console-font|mouse|boot|bootkey|recovery|setup|cursor|resolvconf'
OLDRX="(promptli|zyvun)-($CMDS)\\b|/usr/local/s?bin/(promptli|zyvun)\\b|/(etc|opt)/(promptli|zyvun)\\b"
rewrite() {
    grep -qIE "$OLDRX" "$1" 2>/dev/null || return 0
    sed -i -E "s#(promptli|zyvun)-($CMDS)\\b#zyvon-\\2#g; s#/usr/local/(s?bin)/(promptli|zyvun)\\b#/usr/local/\\1/zyvon#g; s#/(etc|opt)/(promptli|zyvun)\\b#/\\1/zyvon#g" "$1"
    say "old names replaced in $1"
    case "$1" in /etc/systemd/*|/usr/lib/systemd/*|/lib/systemd/*) SYSTEMD_CHANGED=1 ;; esac
}
for d in /etc/systemd /usr/lib/systemd/system /etc/apt/apt.conf.d /etc/kernel \
         /etc/initramfs /etc/initramfs-tools /etc/grub.d /etc/cron.d /etc/sudoers.d \
         /etc/profile.d /etc/fish /etc/skel /etc/zyvon /etc/zyvun /etc/promptli \
         /usr/local/bin /usr/local/sbin; do
    [ -d "$d" ] || continue
    find "$d" -xdev -type f -size -512k 2>/dev/null > "$M/.files"
    while read -r f; do
        case "$f" in /usr/local/sbin/zyvon-migrate) continue ;; esac
        rewrite "$f"
    done < "$M/.files"
done
rm -f "$M/.files"
for f in /etc/default/grub /etc/crontab /etc/profile /etc/bash.bashrc; do
    [ -f "$f" ] && rewrite "$f"
done
homes | while IFS=: read -r u h; do
    for f in "$h/.bashrc" "$h/.profile" "$h/.bash_profile" "$h/.bash_aliases" \
             "$h/.config/fish/config.fish"; do
        [ -f "$f" ] && rewrite "$f"
    done
done

# ── 2. Files and units with old names ─────────────────────────
# zyvun-cursor.service -> zyvon-cursor.service, 90-zyvun.conf -> 90-zyvon.conf,
# getty@tty1.service.d/zyvun-getty.conf -> zyvon-getty.conf, … When the
# zyvon file already exists (shipped by this release) the old one goes;
# otherwise it is renamed. Symlinks (enabled units) keep pointing at the
# renamed unit, so what was enabled stays enabled.
newname() { printf '%s' "$1" | sed 's/promptli/zyvon/g; s/zyvun/zyvon/g'; }
migrate_path() {
    old=$1
    new="$(dirname "$old")/$(newname "$(basename "$old")")"
    [ "$old" = "$new" ] && return 0
    if [ -L "$old" ]; then
        if [ -e "$new" ] || [ -L "$new" ]; then rm -f "$old"
        else ln -s "$(newname "$(readlink "$old")")" "$new" && rm -f "$old"; fi
    elif [ -d "$old" ]; then
        if [ -d "$new" ]; then cp -an "$old/." "$new/" 2>/dev/null; rm -rf "$old"
        else mv "$old" "$new"; fi
    elif [ -e "$new" ]; then rm -f "$old"
    else mv "$old" "$new"; fi
    say "$old -> $new"
    case "$old" in /etc/systemd/*|/usr/lib/systemd/*|/lib/systemd/*) SYSTEMD_CHANGED=1 ;; esac
}
for d in /etc/systemd /usr/lib/systemd/system /etc/sysctl.d /etc/apt/apt.conf.d \
         /etc/profile.d /etc/sudoers.d /etc/tmpfiles.d /etc/udev/rules.d \
         /etc/initramfs-tools /etc/kernel /etc/grub.d /etc/zyvun /etc/promptli \
         /etc/skel /opt/zyvun /opt/promptli; do
    [ -d "$d" ] || continue
    find "$d" -xdev -depth \( -name '*promptli*' -o -name '*zyvun*' \) 2>/dev/null > "$M/.list"
    while read -r p; do migrate_path "$p"; done < "$M/.list"
done
rm -f "$M/.list"
# Old top-level dirs: their contents go to the zyvon dir (nothing that is
# already there gets overwritten), then the old dir is removed.
for pair in /etc/zyvun:/etc/zyvon /etc/promptli:/etc/zyvon /opt/zyvun:/opt/zyvon \
            /opt/promptli:/opt/zyvon /var/lib/zyvun:/var/lib/zyvon; do
    old=${pair%%:*}; new=${pair##*:}
    [ -d "$old" ] && [ ! -L "$old" ] || continue
    mkdir -p "$new" && cp -an "$old/." "$new/" 2>/dev/null && rm -rf "$old" && say "$old merged into $new"
done
# The AUR package list moved from /var/lib/promptli to /var/lib/zyvon.
if [ -f /var/lib/promptli/aur-pkgs ]; then
    cat /var/lib/promptli/aur-pkgs /var/lib/zyvon/aur-pkgs 2>/dev/null | sed '/^$/d' | sort -u > /var/lib/zyvon/aur-pkgs.new \
        && mv /var/lib/zyvon/aur-pkgs.new /var/lib/zyvon/aur-pkgs
fi
if [ -d /var/lib/promptli ]; then
    cp -an /var/lib/promptli/. /var/lib/zyvon/ 2>/dev/null; rm -rf /var/lib/promptli && say "/var/lib/promptli merged into /var/lib/zyvon"
fi
rm -f /etc/zyvon/promptli-os-release /etc/zyvon/zyvun-os-release
# Per user: ~/.config/zyvun or ~/.config/promptli -> ~/.config/zyvon
# (as the user, see as_owner).
homes | while IFS=: read -r u h; do
    for o in "$h/.config/zyvun" "$h/.config/promptli"; do
        [ -d "$o" ] && [ ! -L "$o" ] || continue
        as_owner "$h" sh -c 'mkdir -p "$1/.config/zyvon" && cp -an "$2/." "$1/.config/zyvon/" 2>/dev/null && rm -rf "$2"' \
            sh "$h" "$o" && say "$o merged into $h/.config/zyvon"
    done
done

# ── 3. Old commands: promptli-* and zyvun-* are removed ──────
# Only once nothing refers to them any more. When this run just rewrote
# systemd units (the tty1 getty drop-in calls zyvun-getty on old installs),
# systemd is reloaded first: at boot this runs before any getty starts, so
# they start with the new units. If the reload fails, the old commands
# stay until the next run.
if [ "$SYSTEMD_CHANGED" = 1 ] && [ "$IN_CHROOT" = 0 ]; then
    if timeout 90 systemctl daemon-reload 2>/dev/null; then
        SYSTEMD_CHANGED=0
        say "systemd reloaded with the renamed units"
    fi
fi
if [ "${ZYVON_MIGRATE_BOOT:-0}" = 1 ] && [ "$SYSTEMD_CHANGED" = 1 ]; then
    say "old commands stay until the next boot (systemd reload failed)"
    DEFERRED=1
else
    for f in /usr/local/bin/promptli* /usr/local/bin/zyvun* /usr/local/sbin/promptli* /usr/local/sbin/zyvun*; do
        [ -e "$f" ] || [ -L "$f" ] || continue
        new="$(dirname "$f")/$(newname "$(basename "$f")")"
        if [ -e "$new" ]; then rm -f "$f" && say "removed $f (now $(basename "$new"))"
        else mv "$f" "$new" && say "$f renamed to $new"; fi
    done
fi
fi   # QUICK

# ── 4. Hostname from the old live images ──────────────────────
H=$(cat /etc/hostname 2>/dev/null)
if [ "$H" = zyvun ] || [ "$H" = promptli ]; then
    echo zyvon > /etc/hostname
    sed -i -E "s/^(127\.0\.1\.1[[:space:]]+)$H\b/\1zyvon/" /etc/hosts
    grep -qE '^127\.0\.1\.1[[:space:]]' /etc/hosts || echo '127.0.1.1	zyvon' >> /etc/hosts
    [ "$IN_CHROOT" = 1 ] || hostname zyvon 2>/dev/null || true
    say "hostname $H -> zyvon"
fi

# ── 5. Login shell: bash on editions 1-3 (once) ───────────────
# Edition 2 used dash: no line editing, so the arrow keys printed ^[[A.
if [ "$ED" != 4 ] && [ ! -e "$M/shell-bash-1" ] && [ -x /bin/bash ]; then
    homes | while IFS=: read -r u h; do
        sh_=$(getent passwd "$u" | cut -d: -f7)
        case "$sh_" in
            /bin/dash|/usr/bin/dash|/bin/sh|/usr/bin/sh)
                usermod -s /bin/bash "$u" 2>/dev/null && say "login shell of $u: $sh_ -> bash" ;;
            *) continue ;;
        esac
        [ -d "$h" ] || continue
        # (as the user, see as_owner)
        if ! as_owner "$h" grep -qs '/etc/zyvon/bashrc' "$h/.bashrc"; then
            if as_owner "$h" test -f "$h/.bashrc"; then
                printf '\n# zyvon OS: shared bash setup (prompt, history, completion)\n[ -f /etc/zyvon/bashrc ] && . /etc/zyvon/bashrc\n' \
                    | as_owner "$h" tee -a "$h/.bashrc" >/dev/null
            else
                as_owner "$h" cp /etc/skel/.bashrc "$h/.bashrc"
            fi
        fi
        if ! as_owner "$h" test -f "$h/.profile" && ! as_owner "$h" test -f "$h/.bash_profile" \
           && [ -f /etc/skel/.profile ]; then
            as_owner "$h" cp /etc/skel/.profile "$h/.profile"
        fi
    done
    sed -i -E 's|^SHELL=(/usr)?/bin/(dash|sh)$|SHELL=/bin/bash|' /etc/default/useradd 2>/dev/null
    : > "$M/shell-bash-1"
fi

# ── 6. The new zyvon logo, forced on once ─────────────────────
# Every user's fastfetch config is replaced by the zyvon one (the old file
# is kept as config.jsonc.old) and the logo is switched back on. After
# this, your own changes stay — `zyvon-logo off` hides it for good.
if [ ! -e "$M/logo-1" ] && [ -f /etc/fastfetch/config.jsonc ]; then
    homes | while IFS=: read -r u h; do
        [ -d "$h" ] || continue
        # (as the user, see as_owner)
        as_owner "$h" sh -c 'c="$1/.config/fastfetch/config.jsonc"
            if [ -f "$c" ] && ! grep -q /usr/share/zyvon/logo.txt "$c"; then
                cp -f "$c" "$c.old"
            fi
            mkdir -p "$1/.config/fastfetch" && cp -f /etc/fastfetch/config.jsonc "$c"
            rm -f "$1/.config/zyvon/logo-off"' sh "$h"
    done
    : > "$M/logo-1"
    say "new zyvon logo on for every user"
fi

# ── 7. Old kernel: 7.3.5-promptli.2 goes once 7.x-zyvon has booted ──
# Never touches the running kernel: only runs when the zyvon kernel is
# the one that booted (so it is known to work on this machine).
case "$(uname -r)" in
    *-zyvon*)
        KGONE=0
        for k in /lib/modules/*promptli*; do
            [ -d "$k" ] || continue
            rel=$(basename "$k")
            [ "$rel" = "$(uname -r)" ] && continue
            pk=$(dpkg -S "/boot/vmlinuz-$rel" 2>/dev/null | cut -d: -f1)
            if [ -n "$pk" ]; then
                DEBIAN_FRONTEND=noninteractive apt-get purge -y -q "$pk" "linux-headers-$rel" >/dev/null 2>&1 \
                    || DEBIAN_FRONTEND=noninteractive apt-get purge -y -q "$pk" >/dev/null 2>&1
            fi
            rm -rf "/lib/modules/$rel" "/usr/lib/modules/$rel"
            rm -f "/boot/vmlinuz-$rel" "/boot/initrd.img-$rel" "/boot/initrd.img-$rel.bak" \
                  "/boot/config-$rel" "/boot/System.map-$rel"
            KGONE=1
            say "removed the old kernel $rel"
        done
        if [ "$KGONE" = 1 ]; then
            update-grub >/dev/null 2>&1 || true
            [ -x /usr/local/bin/zyvon-boot ] && /usr/local/bin/zyvon-boot setup >/dev/null 2>&1 || true
        fi ;;
esac

# ── 8. Identity: os-release, dpkg vendor ──────────────────────
[ -x /usr/local/bin/zyvon-os-release-restore ] && /usr/local/bin/zyvon-os-release-restore

# Mistakes in the files of Debian packages; apt sees to it from now on.
[ -x /usr/local/lib/zyvon/package-fixes ] && /usr/local/lib/zyvon/package-fixes

# ── 9. tmpfiles: the installer wrote real line breaks ─────────
# Installs made before 1.41.1/2.5.1/3.5.1/4.6.1 have "FONT=..." on its own line in
# /etc/tmpfiles.d/debian.conf (systemd-tmpfiles: "Syntax error" at every
# boot, and a recreated vconsole.conf would lose the font). Only our own
# file (zyvon/zyvun/promptli marker on line 1) is rewritten.
TF=/etc/tmpfiles.d/debian.conf
if head -n1 "$TF" 2>/dev/null | grep -qiE '^# (zyvon|zyvun|promptli):' && grep -qE '^(FONT|KEYMAP)=' "$TF"; then
    cat > "$TF" << 'TCF'
# zyvon: shadows Debian's debian.conf — keeps the console keymap instead
# of re-symlinking /etc/vconsole.conf to /etc/default/keyboard.
L /run/shm - - - - /dev/shm
d /run/sendsigs.omit.d 0755 root root -
d /run/lock 1777 root root -
L+ /etc/mtab - - - - ../proc/self/mounts
L+ /etc/default/locale - - - - ../locale.conf
f /etc/vconsole.conf 0644 root root - KEYMAP=us\nFONT=zyvon16\n
TCF
    say "repaired /etc/tmpfiles.d/debian.conf"
fi

# ── 10. The live image's default account (once) ───────────────
# Older installers copied the live account (zyvon/zyvon, zyvun/zyvun,
# promptli/promptli — all in sudo, reachable over SSH) onto the installed
# system next to the user's own account. Remove it only when it is
# clearly that leftover: another real user exists, its password is still
# the factory default (its own name), and nobody is logged in as it.
# Not by process: Docker containers often run as uid 1000 too.
# Installers since 1.41.2 / 2.5.2 / 3.5.1 / 4.6.1 remove it themselves:
# there an account called zyvon is the user's OWN (the installer's default
# name and password) and must never go when a second user is added. So
# this runs once per machine, and never on machines those installers made.
LIVE_ACCOUNT_CHECK=0
if [ ! -e "$M/live-account-1" ]; then
    IV=$(sed -n 's/.*"version": *"\([0-9.]*\)".*/\1/p' /etc/zyvon/install.json 2>/dev/null | head -1)
    case "$IV" in
        1.*) IV_FIXED=1.41.2 ;; 2.*) IV_FIXED=2.5.2 ;;
        3.*) IV_FIXED=3.5.1 ;; 4.*) IV_FIXED=4.6.1 ;; *) IV_FIXED= ;;
    esac
    if [ -z "$IV_FIXED" ] || ! dpkg --compare-versions "$IV" ge "$IV_FIXED" 2>/dev/null; then
        LIVE_ACCOUNT_CHECK=1
    fi
    : > "$M/live-account-1"
fi
REAL_USERS=$(getent passwd | awk -F: '$3 >= 1000 && $3 < 60000 {print $1}')
for lu in zyvon zyvun promptli; do
    [ "$LIVE_ACCOUNT_CHECK" = 1 ] || break
    id "$lu" >/dev/null 2>&1 || continue
    printf '%s\n' $REAL_USERS | grep -qvx "$lu" || continue
    h=$(getent shadow "$lu" | cut -d: -f2)
    case "$h" in '$'*) ;; *) continue ;; esac
    perl -e 'exit((crypt($ARGV[0], $ARGV[1]) eq $ARGV[1]) ? 0 : 1)' "$lu" "$h" 2>/dev/null || continue
    loginctl list-sessions --no-legend 2>/dev/null | awk '{print $3}' | grep -qx "$lu" && continue
    who 2>/dev/null | awk '{print $1}' | grep -qx "$lu" && continue
    home=$(getent passwd "$lu" | cut -d: -f6)
    # Anything besides the default dotfiles in the home is kept (moved to
    # /root) instead of deleted.
    if [ -d "$home" ] && [ -n "$(find "$home" -mindepth 1 -maxdepth 1 ! -name '.*' 2>/dev/null | head -1)" ]; then
        mv "$home" "/root/old-home-$lu" 2>/dev/null && say "kept the files of $lu in /root/old-home-$lu"
    fi
    if userdel -f -r "$lu" 2>/dev/null || userdel -f "$lu" 2>/dev/null; then
        rm -rf "/home/$lu"
        say "removed the default live account $lu (password was still $lu)"
    fi
done

# ── 11. Locale: UTF-8 that this machine really has ────────────
# Only the built-in C.UTF-8 locale exists (none is generated). A missing
# /etc/locale.conf, or one naming a locale that is not installed, leaves
# every program in plain ASCII, where letters like õ ä ж do not show.
# (LANG=C or POSIX is somebody's choice: kept.)
L=$(sed -n 's/^LANG=//p' /etc/locale.conf 2>/dev/null | tr -d '"' | head -1)
case "$L" in
    C.UTF-8|C.utf8|C|POSIX) ;;
    *)
        if [ -z "$L" ] || ! { [ -e /usr/lib/locale/locale-archive ] || \
            [ -d "/usr/lib/locale/$L" ] || [ -d "/usr/lib/locale/${L%%.*}.utf8" ]; }; then
            rm -f /etc/locale.conf
            echo LANG=C.UTF-8 > /etc/locale.conf
            say "locale: LANG=C.UTF-8 (was ${L:-not set})"
        fi ;;
esac

# ── 12. One SSH agent per user (once) ─────────────────────────
# /etc/profile.d/zyvon-ssh-agent.sh points every login at the agent of
# openssh-client's ssh-agent.socket; make sure that socket is on.
if [ ! -e "$M/ssh-agent-1" ] && [ -f /usr/lib/systemd/user/ssh-agent.socket ]; then
    if [ ! -e /etc/systemd/user/sockets.target.wants/ssh-agent.socket ]; then
        mkdir -p /etc/systemd/user/sockets.target.wants
        ln -s /usr/lib/systemd/user/ssh-agent.socket /etc/systemd/user/sockets.target.wants/ssh-agent.socket \
            && say "per-user SSH agent socket enabled"
    fi
    : > "$M/ssh-agent-1"
fi

# ── 13. Fast boot (zyvon-boot-tune) ───────────────────────────
# Small initramfs, no GRUB menu or wait, the EFI partition mounted on use,
# no boot-time jobs, one firmware entry "zyvon OS". After an update it runs
# here; at boot its timer does it 30 s later, off the way to the login.
if [ -x /usr/local/sbin/zyvon-boot-tune ] && [ -f /etc/systemd/system/zyvon-boot-tune.timer ]; then
    if [ ! -e "$M/boot-tune-1" ]; then
        mkdir -p /etc/systemd/system/timers.target.wants
        ln -sf /etc/systemd/system/zyvon-boot-tune.timer /etc/systemd/system/timers.target.wants/zyvon-boot-tune.timer
        : > "$M/boot-tune-1"
        SYSTEMD_CHANGED=1
    fi
    if [ "${ZYVON_MIGRATE_BOOT:-0}" != 1 ] && [ "$IN_CHROOT" = 0 ]; then
        /usr/local/sbin/zyvon-boot-tune apply --if-needed
    fi
fi

# ── 14. Memory: zram swap + earlyoom (once; after an update) ────
# The settings ship in the update; the two small packages come from apt.
if [ "$IN_CHROOT" = 0 ] && [ "${ZYVON_MIGRATE_BOOT:-0}" != 1 ] && [ ! -e "$M/memory-1" ] && \
   [ -f /etc/systemd/zram-generator.conf ]; then
    NEED=""
    for p in systemd-zram-generator earlyoom; do
        dpkg -s "$p" >/dev/null 2>&1 || NEED="$NEED $p"
    done
    if [ -z "$NEED" ] || DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
            -o Dpkg::Options::=--force-confold $NEED >/dev/null 2>&1; then
        : > "$M/memory-1"
        systemctl daemon-reload 2>/dev/null
        systemctl start dev-zram0.swap 2>/dev/null
        systemctl enable --now earlyoom.service >/dev/null 2>&1
        systemd-tmpfiles --create /etc/tmpfiles.d/zyvon-memory.conf 2>/dev/null
        sysctl -q -w vm.page-cluster=0 2>/dev/null
        [ -n "$NEED" ] && say "compressed swap in RAM (zram) and earlyoom are on"
    else
        say "zram/earlyoom not installed yet (no network?) - the next update tries again"
    fi
fi

# ── 15. The console terminal: cage + foot (once; after an update) ──
# zyvon-term ships in the update; foot, cage (with Mesa) and the fonts
# come from apt. Editions 1, 3 and 4 (the Server edition stays plain).
if [ "$IN_CHROOT" = 0 ] && [ "${ZYVON_MIGRATE_BOOT:-0}" != 1 ] && [ ! -e "$M/term-1" ] && \
   [ "$ED" != 2 ] && [ -f /etc/zyvon/foot.ini ]; then
    NEED=""
    for p in cage foot fontconfig fonts-jetbrains-mono fonts-noto-color-emoji; do
        dpkg -s "$p" >/dev/null 2>&1 || NEED="$NEED $p"
    done
    if [ -z "$NEED" ] || DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
            -o Dpkg::Options::=--force-confold $NEED >/dev/null 2>&1; then
        : > "$M/term-1"
        [ -n "$NEED" ] && say "the modern console terminal is installed: type zyvon-term on a console (zyvon-term on opens it at every console login)"
    else
        say "console terminal (cage + foot) not installed yet (no network?) - the next update tries again"
    fi
fi

# ── 16. Console keyboard: US at the login prompt, yours after login ──
# zyvon-kb now runs from PAM at console login and logout (as root, no
# sudo). The old per-shell hook (autostart.d/15-keymap.sh) called
# `sudo -n zyvon-kb`, which never worked with a password. Checked at every
# run: a `login` package update with a new /etc/pam.d/login drops the line.
if [ -f /etc/pam.d/login ] && [ -x /usr/local/bin/zyvon-kb ] && \
   ! grep -q 'zyvon-kb --pam' /etc/pam.d/login; then
    if grep -q '^@include common-session$' /etc/pam.d/login; then
        sed -i '/^@include common-session$/a session    optional   pam_exec.so quiet /usr/local/bin/zyvon-kb --pam' /etc/pam.d/login
    else
        echo 'session    optional   pam_exec.so quiet /usr/local/bin/zyvon-kb --pam' >> /etc/pam.d/login
    fi
    say "console keyboard: your layout after login, US at the login prompt (zyvon-kb)"
fi
grep -qs 'sudo -n zyvon-kb' /etc/zyvon/autostart.d/15-keymap.sh && rm -f /etc/zyvon/autostart.d/15-keymap.sh
# Older zyvon-kb versions wrote their argument into /etc/vconsole.conf AND
# /etc/default/keyboard (console names: "et" is Amharic in XKB) and
# `zyvon-kb --help` wrote "--help" there: the login prompt must be US.
if [ ! -e "$M/keymap-1" ]; then
    KMV=$(sed -n 's/^KEYMAP=//p' /etc/vconsole.conf 2>/dev/null | tr -d '"' | head -n1)
    XL=$(sed -n 's/^XKBLAYOUT=//p' /etc/default/keyboard 2>/dev/null | tr -d '"' | head -n1)
    if [ -n "$XL" ] && [ "$XL" != us ] && { [ "$XL" = "$KMV" ] || [ "${XL#-}" != "$XL" ]; }; then
        sed -i -e 's/^XKBLAYOUT=.*/XKBLAYOUT="us"/' -e 's/^XKBVARIANT=.*/XKBVARIANT=""/' /etc/default/keyboard
        sed -i 's/^KEYMAP=.*/KEYMAP=us/' /etc/vconsole.conf 2>/dev/null
        case "$XL" in
            -*) ;;
            *) [ -s /etc/zyvon/keymap ] || echo "$XL" > /etc/zyvon/keymap ;;
        esac
        HOME=/nonexistent setupcon --force --save-only >/dev/null 2>&1 || true
        # At boot nobody is logged in yet: load US for the login prompt now.
        if [ "$IN_CHROOT" = 0 ] && [ "${ZYVON_MIGRATE_BOOT:-0}" = 1 ]; then
            HOME=/nonexistent setupcon -k --force >/dev/null 2>&1 || true
        fi
        say "console keyboard: login prompt back to US (was $XL)"
    fi
    : > "$M/keymap-1"
fi

# ── 17. Drivers built on this PC (after an update) ─────────────
# An update brings the kernel's own module lists, and those know nothing of
# modules built here: without this, NVIDIA's driver was gone after it. For a
# new kernel they are built now, before it starts. (Quick when there are none.)
if [ "$IN_CHROOT" = 0 ] && [ "${ZYVON_MIGRATE_BOOT:-0}" != 1 ] && [ -x /usr/local/bin/zyvon-driver ]; then
    /usr/local/bin/zyvon-driver rebuild
    # An NVIDIA card on the slow open driver: say what helps. (Never
    # installed unasked.)
    NVC=$(/usr/local/bin/zyvon-driver list 2>/dev/null | awk -F'\t' '$1 == "missing" && $2 == "nvidia" { print $4; exit }')
    [ -z "$NVC" ] || say "graphics: ${NVC%%:*} runs on the slow open driver. NVIDIA's own: sudo zyvon-driver install nvidia"
fi

# ── 18. The boot screen (zyvon-qr) ─────────────────────────────
# Edition 4's key window (hold any key while it starts) is gone: the way to
# the recovery screen is the command zyvon-recovery.
if [ -x /usr/local/bin/zyvon-qr ]; then
    for f in /etc/systemd/system/sysinit.target.wants/zyvon-bootkey.service \
             /etc/systemd/system/zyvon-bootkey.service /usr/local/bin/zyvon-bootkey; do
        { [ -e "$f" ] || [ -L "$f" ]; } && rm -f "$f" && SYSTEMD_CHANGED=1
    done
    # The boots of the last weeks, from the journal, so that zyvon-qr -l has
    # something to show from the start.
    if [ "$IN_CHROOT" = 0 ] && [ "${ZYVON_MIGRATE_BOOT:-0}" != 1 ] && [ ! -e "$M/qr-1" ]; then
        nice /usr/local/bin/zyvon-qr import >/dev/null 2>&1
        : > "$M/qr-1"
        say "new: zyvon-qr shows the errors of a boot as a QR code (zyvon-qr -h), zyvon-recovery opens the recovery screen"
    fi
fi
# /etc/resolv.conf is a line for systemd-tmpfiles now: the service for it
# held up every boot.
if [ -f /etc/tmpfiles.d/10-zyvon-resolv.conf ] && [ -f /etc/systemd/system/zyvon-resolvconf.service ]; then
    rm -f /etc/systemd/system/sysinit.target.wants/zyvon-resolvconf.service /etc/systemd/system/zyvon-resolvconf.service
    SYSTEMD_CHANGED=1
fi

if [ "$SYSTEMD_CHANGED" = 1 ] && [ "$IN_CHROOT" = 0 ]; then
    systemctl daemon-reload 2>/dev/null || true
fi
if [ "${ZYVON_MIGRATE_BOOT:-0}" = 1 ] && [ "$QUICK" = 0 ] && [ "$DEFERRED" = 0 ] && [ -n "$STAMP" ]; then
    echo "$STAMP" > "$M/boot-stamp"
fi
# The boot need not wait for this script again until it changes.
if [ -n "$STAMP" ] && [ "$(cat "$M/boot-stamp" 2>/dev/null)" = "$STAMP" ] && [ ! -e "$M/booted-$STAMP" ]; then
    rm -f "$M"/booted-*
    : > "$M/booted-$STAMP"
fi
exit 0
X
# Before the login only on the first boot after this script changed (the
# mark is its checksum); on the others zyvon-boot-tune.service runs it, half
# a minute after the boot.
MIGRATE_STAMP=$(cksum < "$INCLUDES/usr/local/sbin/zyvon-migrate" | cut -d' ' -f1)
cat > "$INCLUDES/etc/systemd/system/zyvon-migrate.service" << X
[Unit]
Description=zyvon: move older installs to the current names and defaults
After=local-fs.target
Before=systemd-user-sessions.service getty.target zyvon-console-font.service
ConditionPathExists=!/var/lib/zyvon/migrate/booted-$MIGRATE_STAMP

[Service]
Type=oneshot
Environment=ZYVON_MIGRATE_BOOT=1
ExecStart=/usr/local/sbin/zyvon-migrate

[Install]
WantedBy=multi-user.target
X
ln -sf /etc/systemd/system/zyvon-migrate.service \
    "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvon-migrate.service"

# ── zyvon extras: packages pkx installs with a script ───
# Some zyvon software is in no Debian or AUR repository. For those,
# `pkx install <name>` (and `pacman -S <name>`) runs
# /usr/share/zyvon/extras/<name>.sh, which sets the package up properly
# (its own apt repository, so `pkx -Syu` updates it later).
mkdir -p "$INCLUDES/usr/share/zyvon/extras"
install -m 755 "$SCRIPT_DIR_REPO"/tools/extras/*.sh "$INCLUDES/usr/share/zyvon/extras/"
cat > "$INCLUDES/usr/share/zyvon/extras/duxdm.sh" << 'X'
#!/bin/sh
# duxdm — the zyvon TUI display manager (Rust): a login in a box in the
# middle of the screen, then your desktop. Installed from its signed apt
# repository, so later versions arrive with `pkx update` like every other
# package.
set -e
REPO_URL="https://zyvon.download/duxdm-repo"
KEYRING=/etc/apt/keyrings/duxdm.gpg
LIST=/etc/apt/sources.list.d/duxdm.list
[ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
echo "[duxdm] adding the duxdm apt repository"
mkdir -p /etc/apt/keyrings
curl -fsSL --retry 2 "$REPO_URL/keyring.gpg" -o "$KEYRING.tmp"
mv "$KEYRING.tmp" "$KEYRING"
chmod 644 "$KEYRING"
printf 'deb [signed-by=%s] %s stable main\n' "$KEYRING" "$REPO_URL" > "$LIST"
apt-get update -o Dir::Etc::sourcelist="$LIST" -o Dir::Etc::sourceparts=- \
    -o APT::Get::List-Cleanup=0 -qq
echo "[duxdm] installing"
# Noninteractive: xserver-xorg-core's keyboard-configuration would
# otherwise stop on a debconf dialog on minimal systems.
DEBIAN_FRONTEND=noninteractive apt-get install -y duxdm
echo
echo "duxdm is installed. It takes over tty1 from the next boot"
echo "(start it now: sudo systemctl start duxdm)."
echo "With one desktop installed it starts after your password. With more you"
echo "choose from a list, or write your default into ~/.config/duxdm/config"
echo "(Ctrl+Y at the login brings the list then)."
echo "Back to the plain login: sudo systemctl disable duxdm"
X
chmod 755 "$INCLUDES/usr/share/zyvon/extras/duxdm.sh"

# ntopng: Debian 13 has none, and the AUR's old ntop needs Python 2. ntop
# publishes official Debian 13 packages; its own repo-setup package reads
# the distribution from lsb_release ("Zyvon", 1.42.0) and would write a
# broken source line, so the line is written here with Debian's codename.
cat > "$INCLUDES/usr/share/zyvon/extras/ntopng.sh" << 'X'
#!/bin/sh
# ntopng — web-based network traffic monitor (ntop's successor), from ntop's official Debian repository
set -e
[ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
case "$(uname -m)" in
    x86_64) ARCH=x64 ;;
    *) echo "ntopng: ntop publishes Debian packages for x86_64 only (this is $(uname -m))" >&2; exit 1 ;;
esac
case "$(cut -d. -f1 /etc/debian_version 2>/dev/null)" in
    12) REL=bookworm ;;
    14) REL=forky ;;
    *) REL=trixie ;;
esac
BASE="https://packages.ntop.org/apt-stable/$REL"
KEYRING=/etc/apt/keyrings/ntop.gpg
LIST=/etc/apt/sources.list.d/ntop-stable.list
# ntop's own repo package (from an earlier try) rewrites $LIST wrongly
# on every upgrade: it goes, the key and source line below replace it.
if dpkg-query -W -f='${Status}' apt-ntop-stable 2>/dev/null | grep -q 'ok installed'; then
    DEBIAN_FRONTEND=noninteractive apt-get purge -y -q apt-ntop-stable >/dev/null || true
fi
echo "[ntopng] adding ntop's apt repository ($REL)"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
curl -fsSL --retry 2 "$BASE/all/apt-ntop-stable.deb" -o "$T/repo.deb"
dpkg-deb -x "$T/repo.deb" "$T/x"
mkdir -p /etc/apt/keyrings
install -m 644 "$T/x/usr/share/keyrings/ntop-archive-keyring.gpg" "$KEYRING"
printf 'deb [signed-by=%s] %s/ %s/\ndeb [signed-by=%s] %s/ all/\n' \
    "$KEYRING" "$BASE" "$ARCH" "$KEYRING" "$BASE" > "$LIST"
apt-get update -o Dir::Etc::sourcelist="$LIST" -o Dir::Etc::sourceparts=- \
    -o APT::Get::List-Cleanup=0 -qq
echo "[ntopng] installing (ntopng, its data files and redis)"
DEBIAN_FRONTEND=noninteractive apt-get install -y ntopng
# The web address from ntopng's own config (ntop's package: -w=0, i.e. no
# plain HTTP, and -W=3001, HTTPS with a self-signed certificate).
CONF=/etc/ntopng/ntopng.conf
HTTP=$(sed -n 's/^-w=//p' "$CONF" 2>/dev/null | tail -1)
HTTPS=$(sed -n 's/^-W=//p' "$CONF" 2>/dev/null | tail -1)
echo
echo "ntopng is installed and runs as a service (ntopng.service)."
if [ -n "$HTTP" ] && [ "$HTTP" != 0 ]; then
    echo "Open http://localhost:${HTTP##*:} in a browser; the first login is admin / admin."
else
    echo "Open https://localhost:${HTTPS:-3001} in a browser (its certificate is self-signed:"
    echo "the browser warns once). The first login is admin / admin."
fi
echo "Settings: $CONF (e.g. -i=<interface> to watch one interface), then"
echo "sudo systemctl restart ntopng."
X
chmod 755 "$INCLUDES/usr/share/zyvon/extras/ntopng.sh"

# ── zyvon logo (all editions) ───────────────────────────
# tools/branding/zyvon-logo.txt is the canonical art: fastfetch's custom
# logo format, $1 = the white frame, $2 = the pink stroke. Every edition
# shows it in every new terminal: fastfetch where installed (1/3/4),
# zyvon-fetch (plain sh, no extra packages) on edition 2.
install -D -m 644 "$SCRIPT_DIR_REPO/tools/branding/zyvon-logo.txt" "$INCLUDES/usr/share/zyvon/logo.txt"
install -D -m 644 "$SCRIPT_DIR_REPO/tools/branding/zyvon-logo.svg" "$INCLUDES/usr/share/zyvon/zyvon-logo.svg"
# LOGO=zyvon in os-release: desktops and system tools look the icon up by name.
install -D -m 644 "$SCRIPT_DIR_REPO/tools/branding/zyvon-logo.svg" "$INCLUDES/usr/share/pixmaps/zyvon.svg"
install -D -m 644 "$SCRIPT_DIR_REPO/tools/branding/zyvon-logo.svg" "$INCLUDES/usr/share/icons/hicolor/scalable/apps/zyvon.svg"

# Colours: the stroke is #d70a6c in true-colour terminals — on the Linux
# console the kernel maps it to bright magenta, which zyvon sets to the
# brand pink #d70a53 (zyvon-console-font), so both look right.
mkdir -p "$INCLUDES/etc/fastfetch" "$INCLUDES/etc/xdg/fastfetch" "$INCLUDES/etc/skel/.config/fastfetch"
cat > "$INCLUDES/etc/fastfetch/config.jsonc" << 'X'
// zyvon OS fastfetch config. Logo: /usr/share/zyvon/logo.txt.
// Your own copy is ~/.config/fastfetch/config.jsonc: change it freely.
{
    "$schema": "https://github.com/fastfetch-cli/fastfetch/raw/dev/doc/json_schema.json",
    "logo": {
        "type": "file",
        "source": "/usr/share/zyvon/logo.txt",
        "padding": { "left": 1, "right": 3 },
        "position": "left",
        "color": { "1": "bright_white", "2": "38;2;215;10;108" }
    },
    "display": {
        "separator": " -> ",
        "brightColor": false,
        "color": { "keys": "38;2;215;10;108", "title": "bright_white" }
    },
    "modules": [
        "title",
        "separator",
        "os",
        "host",
        "kernel",
        "uptime",
        "packages",
        "shell",
        "cpu",
        "memory",
        "disk",
        "localip",
        "colors"
    ]
}
X
cp "$INCLUDES/etc/fastfetch/config.jsonc" "$INCLUDES/etc/skel/.config/fastfetch/config.jsonc"
# fastfetch also searches XDG_CONFIG_DIRS (/etc/xdg): same file there.
cp "$INCLUDES/etc/fastfetch/config.jsonc" "$INCLUDES/etc/xdg/fastfetch/config.jsonc"

# zyvon-fetch: the logo + system info without fastfetch (edition 2 ships
# no fastfetch; the other editions use it as a fallback).
cat > "$INCLUDES/usr/local/bin/zyvon-fetch" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-fetch"
#!/bin/sh
# zyvon OS — logo + system info (like fastfetch, in plain sh).
LOGO=/usr/share/zyvon/logo.txt
[ -r "$LOGO" ] || exit 0
E=$(printf '\033')
W="${E}[97m"; P="${E}[38;2;215;10;108m"; R="${E}[0m"
# Only PRETTY_NAME, read in a subshell: os-release also sets LOGO=zyvon,
# which would replace the logo path above.
PRETTY_NAME=$(. /etc/os-release 2>/dev/null; printf '%s' "$PRETTY_NAME")
up=$(awk '{s=int($1); d=int(s/86400); h=int(s%86400/3600); m=int(s%3600/60);
      if (d) printf "%d days, ", d; if (h) printf "%d hours, ", h; printf "%d mins", m}' /proc/uptime)
pk=$(dpkg-query -f '.\n' -W 2>/dev/null | wc -l)
cpu=$(sed -n 's/^model name[[:space:]]*: //p' /proc/cpuinfo | head -1)
mem=$(awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} END{printf "%d MiB / %d MiB", (t-a)/1024, t/1024}' /proc/meminfo)
disk=$(df -h / 2>/dev/null | awk 'NR==2{print $3" / "$2" ("$5")"}')
ip=$(hostname -I 2>/dev/null | awk '{print $1}')
u=$(id -un); h=$(hostname)
INFO=$(mktemp)
{
    printf '%s%s@%s%s\n' "$W" "$u" "$h" "$R"
    printf '%s@%s\n' "$u" "$h" | sed 's/./-/g'
    printf '%sOS%s -> %s\n' "$P" "$R" "${PRETTY_NAME:-zyvon OS} $(uname -m)"
    printf '%sKernel%s -> Linux %s\n' "$P" "$R" "$(uname -r)"
    printf '%sUptime%s -> %s\n' "$P" "$R" "$up"
    printf '%sPackages%s -> %s (dpkg)\n' "$P" "$R" "$pk"
    printf '%sShell%s -> %s\n' "$P" "$R" "$(basename "${SHELL:-sh}")"
    [ -n "$cpu" ] && printf '%sCPU%s -> %s\n' "$P" "$R" "$cpu"
    printf '%sMemory%s -> %s\n' "$P" "$R" "$mem"
    printf '%sDisk (/)%s -> %s\n' "$P" "$R" "$disk"
    [ -n "$ip" ] && printf '%sLocal IP%s -> %s\n' "$P" "$R" "$ip"
} > "$INFO"
# Logo on the left, info on the right. Widths are counted on the art
# without the $1/$2 markers, each 3-byte block glyph (U+2580-25BF: █ ▀ ▄)
# as one column, so this works in byte-oriented awks (mawk) too; gawk is
# run on bytes as well (LC_ALL=C), as it warns about the split glyphs.
LC_ALL=C awk -v W="$W" -v P="$P" -v R="$R" -v INFO="$INFO" '
    BEGIN { n = 0; while ((getline l < INFO) > 0) info[n++] = l }
    {
        line[NR] = $0; vis = $0
        gsub(/\$[12]/, "", vis)
        gsub(/\342\226/, "", vis)
        w[NR] = length(vis); if (w[NR] > max) max = w[NR]
    }
    END {
        rows = NR > n ? NR : n
        for (i = 1; i <= rows; i++) {
            l = line[i]; gsub(/\$1/, W, l); gsub(/\$2/, P, l)
            printf " %s%s%" (max - w[i]) "s   %s\n", l, R, "", (i - 1 < n ? info[i - 1] : "")
        }
    }
' "$LOGO"
rm -f "$INFO"
X

# ── Shells: fish config (edition 4) ─────────────────────
if [ "$EDITION" = 4 ]; then
mkdir -p "$INCLUDES/etc/fish/conf.d"
cat > "$INCLUDES/etc/fish/conf.d/zyvon.fish" << 'X'
# zyvon OS (Fast edition) — fish config.
# Admin tools on the PATH, as in the other editions (Arch-style): fish does
# not read /etc/profile.d, so sysctl, swapon, fdisk … were missing for users.
fish_add_path -g /usr/local/sbin /usr/sbin
# Keep text UTF-8, also over SSH: sshd passes the client's LANG/LC_* on,
# and a locale this machine does not have (only C.UTF-8 is built in)
# drops programs to plain ASCII. The check of
# /etc/profile.d/zyvon-locale.sh, which fish does not read; builtins only.
function __zyvon_locale
    for v in LANG LC_ALL LC_CTYPE LC_MESSAGES LC_COLLATE LC_NUMERIC LC_TIME \
            LC_MONETARY LC_PAPER LC_NAME LC_ADDRESS LC_TELEPHONE \
            LC_MEASUREMENT LC_IDENTIFICATION
        set -q $v; or continue
        set -l val $$v
        switch "$val"
            case C.UTF-8 C.utf8 C POSIX
                continue
            case ''
                test $v = LANG; or continue
            case '*'
                test -e /usr/lib/locale/locale-archive; and continue
                test -d /usr/lib/locale/$val; and continue
                test -d /usr/lib/locale/(string split -m1 -f1 . -- $val).utf8; and continue
        end
        if test $v = LANG
            set -gx LANG C.UTF-8
        else
            set -e $v
        end
    end
end
__zyvon_locale
functions -e __zyvon_locale
# Plain prompt that renders everywhere (no powerline glyphs on tty1).
# Plain console: zyvon pink palette + a pink mouse pointer, re-applied
# before each prompt because `reset` restores the kernel defaults. Printed
# from an event handler, NOT inside fish_prompt: fish would count these
# unterminated console codes as 18 visible columns and put the cursor there.
function __zyvon_console --on-event fish_prompt
    test "$TERM" = linux; and printf '\e]P5d70a53\e]PDd70a53\e[?176;0m'
end

# Builtins and fish functions only: no program starts for a prompt.
function fish_prompt
    set -l last_status $status
    set_color green; echo -n $USER@(prompt_hostname)
    set_color cyan; echo -n ' '(prompt_pwd)
    set_color normal
    if test $last_status -ne 0
        set_color red; echo -n ' ✗'; set_color normal
    end
    echo -n '> '
end

# No stock "Welcome to fish" banner: the zyvon logo + tips greet instead.
set -g fish_greeting

# SSH agent: the user's shared one (systemd ssh-agent.socket), so ssh/git
# ask for a key's passphrase once per login, not in every terminal.
if not set -q SSH_AUTH_SOCK; and set -q XDG_RUNTIME_DIR; and test -S $XDG_RUNTIME_DIR/openssh_agent
    set -gx SSH_AUTH_SOCK $XDG_RUNTIME_DIR/openssh_agent
end

# Console login (tty1-tty12): the plain TTY. Only after `zyvon-term on`
# does the login open the modern terminal (foot full screen); ending that
# logs out, and if it cannot start the plain console stays.
# The on-switches are checked here, so a plain login starts no program.
if status is-login; and test "$TERM" = linux; and set -q XDG_VTNR
    and begin; test -e ~/.config/zyvon/term-on; or test -e /etc/zyvon/term-on; end
    and test -x /usr/local/bin/zyvon-term
    /usr/local/bin/zyvon-term auto; and exit
end

# zyvon autostart (logo, tips) in every new terminal: login shells
# and top-level shells (a new terminal window), not in a shell started from
# another shell. The scripts are POSIX sh; `sh script` is not interactive,
# so tell them explicitly (ZYVON_AUTOSTART=1) or their guard skips them.
# One sh for all of them (bash sources them the same way).
if status is-interactive; and begin; status is-login; or test "$SHLVL" -le 1; end
    set -l scripts /etc/zyvon/autostart.d/*.sh ~/.config/zyvon/autostart.d/*.sh
    set -q scripts[1]; and ZYVON_AUTOSTART=1 sh -c 'for f; do [ -x "$f" ] && . "$f"; done' sh $scripts
end

# Useful aliases (the same as the bash config).
alias ..='cd ..'
alias ...='cd ../..'
alias ....='cd ../../..'
alias ll='ls -lh'
alias la='ls -lah'
alias reload='exec fish'
X
fi


# ── bash: the zyvon interactive config (all editions; the login shell on
#    1, 2 and 3). Replaces the old zsh + Oh My Zsh + starship setup, which
#    took ~900 ms to start every shell and ~70 MB of disk.
mkdir -p "$INCLUDES/etc/zyvon" "$INCLUDES/etc/skel"
cat > "$INCLUDES/etc/zyvon/bashrc" << 'X'
# zyvon OS — interactive bash (editions 1, 2 and 3).
# Built for speed: nothing here starts a program while the shell starts
# or while the prompt is drawn (the git branch is read straight from
# .git/HEAD). Your own additions go in ~/.bashrc, after the line that
# sources this file.
case $- in *i*) ;; *) return ;; esac
[ -n "${_ZYVON_BASHRC:-}" ] && return
_ZYVON_BASHRC=1

# PATH: user bins first, admin tools available (no duplicates).
case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) PATH="$HOME/.local/bin:$PATH" ;; esac
case ":$PATH:" in *":/usr/local/sbin:"*) ;; *) PATH="/usr/local/sbin:/usr/sbin:/sbin:$PATH" ;; esac
export PATH

# SSH agent: the user's shared one (also set by /etc/profile.d for login
# shells), so ssh/git ask for a key's passphrase once per login.
if [ -z "${SSH_AUTH_SOCK:-}" ] && [ -S "${XDG_RUNTIME_DIR:-/nonexistent}/openssh_agent" ]; then
    export SSH_AUTH_SOCK="$XDG_RUNTIME_DIR/openssh_agent"
fi

# Console login (tty1-tty12): the plain TTY. Only after `zyvon-term on`
# does the login open the modern terminal (foot full screen, scrollback,
# emoji); ending that logs out, and if it cannot start this console simply
# carries on. `zyvon-term` opens it once from here.
# The on-switches are checked here, so a plain login starts no program.
if [ "$TERM" = linux ] && [ -n "${XDG_VTNR:-}" ] && shopt -q login_shell \
   && { [ -e "$HOME/.config/zyvon/term-on" ] || [ -e /etc/zyvon/term-on ]; } \
   && [ -x /usr/local/bin/zyvon-term ]; then
    /usr/local/bin/zyvon-term auto && exit
fi

# History: big, no duplicates, written after every command (shared
# between open shells when they start).
HISTCONTROL=ignoreboth:erasedups
HISTSIZE=10000
HISTFILESIZE=20000
HISTTIMEFORMAT=
shopt -s histappend checkwinsize autocd cdspell dirspell no_empty_cmd_completion 2>/dev/null

# Line editing: case-insensitive Tab, list on first Tab, Up/Down search
# history for what is already typed (type "git" + Up).
bind 'set completion-ignore-case on' 2>/dev/null
bind 'set show-all-if-ambiguous on' 2>/dev/null
bind 'set colored-stats on' 2>/dev/null
bind 'set mark-symlinked-directories on' 2>/dev/null
bind 'set bell-style none' 2>/dev/null
bind '"\e[A": history-search-backward' 2>/dev/null
bind '"\e[B": history-search-forward' 2>/dev/null
bind '"\eOA": history-search-backward' 2>/dev/null
bind '"\eOB": history-search-forward' 2>/dev/null

# Tab completion for commands and their options (lazy: each command's
# completion loads on its first Tab).
if ! shopt -oq posix && [ -z "${BASH_COMPLETION_VERSINFO:-}" ] \
   && [ -f /usr/share/bash-completion/bash_completion ]; then
    . /usr/share/bash-completion/bash_completion
fi

# fzf: Ctrl-R history search, Ctrl-T file picker, Alt-C cd.
[ -f /usr/share/doc/fzf/examples/key-bindings.bash ] && . /usr/share/doc/fzf/examples/key-bindings.bash

# zoxide: "z part-of-a-dir" jumps there. Its init script is cached (one
# zoxide run per upgrade, not one per shell).
# (hash + BASH_CMDS: the path without a $(...) subshell.)
if hash zoxide 2>/dev/null; then
    _zc="${XDG_CACHE_HOME:-$HOME/.cache}/zyvon/zoxide.bash"
    if [ ! -s "$_zc" ] || [ "${BASH_CMDS[zoxide]}" -nt "$_zc" ]; then
        mkdir -p "${_zc%/*}" && zoxide init bash > "$_zc" 2>/dev/null
    fi
    [ -s "$_zc" ] && . "$_zc"
    unset _zc
fi

# Aliases.
alias ls='ls --color=auto'
alias ll='ls -lh'
alias la='ls -lah'
alias grep='grep --color=auto'
alias ..='cd ..'
alias ...='cd ../..'
alias ....='cd ../../..'
alias reload='exec bash'
[ -f ~/.bash_aliases ] && . ~/.bash_aliases

# Prompt: user@host dir (branch) $ — red ✗ and the code after a failure.
__zyvon_git() {
    local d=$PWD h g
    while [ -n "$d" ]; do
        g=
        if [ -f "$d/.git/HEAD" ]; then
            g=$d/.git
        elif [ -f "$d/.git" ]; then
            # Worktree or submodule: .git holds "gitdir: <the git dir>".
            read -r h < "$d/.git"
            case $h in
                "gitdir: /"*) g=${h#gitdir: } ;;
                "gitdir: "*) g=$d/${h#gitdir: } ;;
            esac
            [ -f "$g/HEAD" ] || g=
        fi
        if [ -n "$g" ]; then
            read -r h < "$g/HEAD"
            case $h in
                "ref: refs/heads/"*) __zyvon_branch=" (${h#ref: refs/heads/})" ;;
                *) __zyvon_branch=" (${h:0:7})" ;;
            esac
            return
        fi
        d=${d%/*}
    done
    __zyvon_branch=
}
__zyvon_prompt() {
    local rc=$?
    __zyvon_status=
    [ $rc -ne 0 ] && __zyvon_status=" ✗$rc"
    __zyvon_git
    history -a
    # Plain console: zyvon pink palette + a pink mouse pointer. Re-applied
    # at every prompt (printf is a builtin: no cost) because `reset`
    # restores the kernel defaults.
    [ "$TERM" = linux ] && printf '\033]P5d70a53\033]PDd70a53\033[?176;0m'
    return $rc
}
PROMPT_COMMAND="__zyvon_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
if [ "$EUID" -eq 0 ]; then _pc='\[\e[1;31m\]#'; else _pc='\[\e[1;32m\]$'; fi
PS1='\[\e[1;32m\]\u@\h\[\e[0m\] \[\e[36m\]\w\[\e[33m\]${__zyvon_branch}\[\e[31m\]${__zyvon_status}\[\e[0m\] '"$_pc"'\[\e[0m\] '
unset _pc

# Plain console: visible, blinking text cursor.
[ "$TERM" = linux ] && printf '\033[?25h\033[?12h'

# zyvon autostart (logo, tips) in every new terminal: login shells
# and top-level shells (a new terminal window) — not in a shell started
# from another shell. Drop scripts in /etc/zyvon/autostart.d/ or
# ~/.config/zyvon/autostart.d/.
if shopt -q login_shell || [ "${SHLVL:-1}" -le 1 ]; then
    for _f in /etc/zyvon/autostart.d/*.sh "$HOME"/.config/zyvon/autostart.d/*.sh; do
        [ -x "$_f" ] && . "$_f"
    done
    unset _f
fi
X
cat > "$INCLUDES/etc/skel/.bashrc" << 'X'
# ~/.bashrc — zyvon OS. The shared setup (prompt, history, completion,
# aliases) lives in /etc/zyvon/bashrc; put your own settings below it.
[ -f /etc/zyvon/bashrc ] && . /etc/zyvon/bashrc
X

# ── Console font: zyvon16/24/32 (Terminus, 512 glyphs) ──
# The console holds 512 glyphs at most. Editions 1/3/4: Terminus + all
# braille (Debian's console fonts have none, so btop graphs and braille
# logos rendered as rows of diamonds). Edition 2 ships no btop/fastfetch,
# so its "letters" fonts spend those slots on letters instead: every
# European Latin letter, Cyrillic and Greek. Built by
# tools/console/mkfont.py; loaded by console-setup (16) and
# zyvon-console-font (the size for the screen).
FONTSET=""
[ "$EDITION" = 2 ] && FONTSET="-letters"
for _fs in 16 24 32; do
    install -D -m 644 "$SCRIPT_DIR_REPO/tools/console/zyvon$_fs$FONTSET.psf.gz" \
        "$INCLUDES/usr/share/consolefonts/zyvon$_fs.psf.gz"
done

# ── Big screens: 12x24 / 16x32 fonts (and a matching mouse pointer) ──
# 8x16 text on a 1920+ pixel screen is tiny, and gpm's pointer is one
# character cell — on a big monitor it was easy to never see it at all.
# 16x32 on 1440p was too big (160x45), so 1080p/1440p get 12x24.
# /etc/zyvon/console-font: auto (default) | 16 | 24 | 32
cat > "$INCLUDES/usr/local/bin/zyvon-console-font" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-console-font"
#!/bin/sh
# zyvon OS — pick the console font for the screen size.
#   zyvon-console-font          apply the configured choice (boot does this)
#   zyvon-console-font 16|24|32 use this size from now on
#   zyvon-console-font auto     choose by screen width again (default)
# (tty1: only the first console, right before the login comes on it;
#  others: the other five, a moment later.)
CONF=/etc/zyvon/console-font
TTYS='1 2 3 4 5 6'
case "${1:-}" in
    tty1) TTYS=1; shift ;;
    others) TTYS='2 3 4 5 6'; shift ;;
esac
if [ -n "${1:-}" ]; then
    case "$1" in
        16|24|32|auto) ;;
        -h|--help) sed -n '2,5s/^# \{0,1\}//p' "$0"; exit 0 ;;
        *) echo "usage: zyvon-console-font [16|24|32|auto]" >&2; exit 2 ;;
    esac
    [ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
    echo "$1" > "$CONF"
fi
WANT=$(cat "$CONF" 2>/dev/null || echo auto)
CHOICE=$WANT
if [ "$WANT" = auto ]; then
    # Aim for roughly 160-240 columns: 8x16 below 1900 px, 12x24 on
    # 1080p/1440p (160 / 213 columns), 16x32 from 3200 px (4K: 240).
    WANT=16
    for f in /sys/class/graphics/fb*/virtual_size; do
        [ -r "$f" ] || continue
        IFS=, read -r w _h < "$f"
        if [ "${w:-0}" -ge 3200 ]; then WANT=32
        elif [ "${w:-0}" -ge 1900 ]; then WANT=24
        fi
        break
    done
fi
FONT=/usr/share/consolefonts/zyvon$WANT.psf.gz
if [ "$(id -u)" != 0 ]; then
    echo "Console font: zyvon$WANT ($CHOICE). Change it: sudo zyvon-console-font 16|24|32|auto"
    exit 0
fi
for t in $TTYS; do
    [ -e /dev/tty$t ] || continue
    [ -f "$FONT" ] && setfont -C /dev/tty$t "$FONT" 2>/dev/null
    # Mouse pointer: gpm marks the pointer cell by XOR-ing its colours with
    # the console's "complement mask" — by default that turns one blank
    # cell dim grey, which on a big screen nobody could find. ESC[?176;0m
    # makes the pointer a bright zyvon-pink block (pink background, bright
    # text; 512-glyph font layout). Palette 5/13 (magenta) = zyvon pink
    # #d70a53, also used by the logo. Set after setfont: a font change
    # switches the attribute layout.
    printf '\033]P5d70a53\033]PDd70a53\033[?176;0m' > /dev/tty$t 2>/dev/null
done
exit 0
X
cat > "$INCLUDES/etc/systemd/system/zyvon-console-font.service" << 'X'
[Unit]
Description=zyvon console font for the screen size
# (The first console gets it from zyvon-bootscreen-end.service, before the
# login; nothing has to wait for the other five.)
After=systemd-vconsole-setup.service console-setup.service systemd-udev-trigger.service
ConditionPathExists=/usr/share/consolefonts/zyvon32.psf.gz

[Service]
Type=oneshot
ExecStart=/usr/local/bin/zyvon-console-font others

[Install]
WantedBy=multi-user.target
X

# ── zyvon-mouse: check and repair the console mouse ──
cat > "$INCLUDES/usr/local/bin/zyvon-mouse" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-mouse"
#!/bin/sh
# zyvon OS — console mouse check + repair (gpm).
case "${1:-}" in
    '') TTY=$(tty 2>/dev/null) || TTY='' ;;
    --tty) TTY=${2:-} ;;   # from the sudo below: sudo runs us in its own pty
    -h|--help)
        echo "Usage: zyvon-mouse"
        echo "Checks the console mouse: lists the mice, installs gpm if needed,"
        echo "(re)starts it, and lets you test the mouse for 5 seconds."
        exit 0 ;;
    *) echo "zyvon-mouse: unknown argument: $1 (zyvon-mouse --help)" >&2; exit 2 ;;
esac
[ "$(id -u)" = 0 ] || exec sudo "$0" --tty "$TTY"
echo "Mice the kernel sees:"
awk '/^N: Name=/{n=$0} /^H: Handlers=.*mouse/{sub(/^N: Name=/,"",n); print "  " n}' /proc/bus/input/devices
[ -e /dev/input/mice ] || echo "  [!] /dev/input/mice is missing (kernel without mousedev)"
if [ ! -x /usr/sbin/gpm ]; then
    echo "Installing gpm ..."
    export DEBIAN_FRONTEND=noninteractive
    L="-o DPkg::Lock::Timeout=300"
    apt-get $L install -y -q gpm || { apt-get $L update -q && apt-get $L install -y -q gpm; } \
        || { echo "[!] could not install gpm (no internet?)"; exit 1; }
fi
cat > /etc/gpm.conf << 'C'
# zyvon OS console mouse (see zyvon-mouse)
device=/dev/input/mice
type=exps2
responsiveness=
repeat_type=none
append=''
sample_rate=
C
systemctl enable gpm >/dev/null 2>&1
systemctl restart gpm
if systemctl is-active --quiet gpm; then
    echo "gpm: running"
else
    echo "[!] gpm failed to start:"; journalctl -b -u gpm --no-pager | tail -n 5; exit 1
fi
if [ -t 0 ]; then
    printf 'Move the mouse now (5 s) ... '
    n=$(timeout 5 head -c 6 /dev/input/mice 2>/dev/null | wc -c)
    if [ "${n:-0}" -gt 0 ]; then echo "movement received."
    else echo "nothing received - is the mouse plugged in?"; fi
fi
# Make the pointer the bright pink block on this console right away.
case "$TTY" in /dev/tty[0-9]*) printf '\033]P5d70a53\033]PDd70a53\033[?176;0m' ;; esac
echo "The pointer is a bright pink block, one character in size; it shows when"
echo "the mouse moves and hides while you type. Left drag selects, middle click"
echo "pastes."
case "$TTY" in /dev/tty[0-9]*) ;; *) echo "(It appears on the local screen, not in an SSH session.)" ;; esac
X

# Machines installed from an ISO without gpm (2.x before 2.5) get it on
# the first boot with internet after the update; skipped once gpm exists.
cat > "$INCLUDES/etc/systemd/system/zyvon-mouse-setup.service" << 'X'
[Unit]
Description=zyvon OS: install the console mouse (gpm) when it is missing
ConditionPathExists=!/usr/sbin/gpm
# After= only: a Wants= would put network-online.target into every boot,
# although this unit is skipped wherever gpm exists (all current images).
# The loop below waits for the internet by itself.
After=network-online.target

[Service]
Type=oneshot
# No internet yet: retry for ~3 minutes, then again on the next boot.
ExecStart=/bin/sh -c 'for i in 1 2 3 4 5 6 7 8 9; do /usr/local/bin/zyvon-mouse && exit 0; sleep 20; done; exit 0'
TimeoutStartSec=20min

[Install]
WantedBy=multi-user.target
X
mkdir -p "$INCLUDES/etc/systemd/system/multi-user.target.wants"
ln -sf /etc/systemd/system/zyvon-mouse-setup.service "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvon-mouse-setup.service"

# ── zyvon-term: the modern terminal on the local console ──
# On request (`zyvon-term`, or at every console login after `zyvon-term
# on`) it starts foot full screen in cage: a real font, true colour, emoji,
# mouse selection and scrollback. A console login itself is the plain TTY.
# The plain Linux console has had no scrollback since kernel 5.9 and draws
# only 512 glyphs. fbterm is NOT used anywhere: its keyboard input is
# broken on modern kernels. foot is CPU-rendered (pixman), so no GPU driver
# can stop it; anything that does fail leaves the plain console, once per boot.
cat > "$INCLUDES/usr/local/bin/zyvon-term" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-term"
#!/bin/sh
# zyvon OS — the modern terminal on the local console, on request.
# A console login (tty1-tty12) is the plain TTY. `zyvon-term` opens foot
# full screen on it, in the TTY's colours and text size: a real font,
# emoji, mouse selection (Ctrl+Shift+C / V copy and paste) and 10000 lines
# of scrollback (Shift+PageUp / PageDown or the mouse wheel). `exit` goes
# back to the TTY; Ctrl+Alt+F1..F6 still switch consoles.
#
#   zyvon-term                open it now (from the plain console)
#   zyvon-term on | off       open it at every console login (you) / don't
#   sudo zyvon-term on --all | off --all     the same for every user
#   zyvon-term plain          (inside it) to the plain console, still logged in
#   zyvon-term status         what the next console login does, and why
#   zyvon-term utf8           plain console: UTF-8 + the zyvon font
# Off for one boot: add zyvon.term=0 to the kernel command line.
# Your own look: ~/.config/foot/foot.ini replaces /etc/zyvon/foot.ini.
VERSION=2.1.0
C="$HOME/.cache/zyvon"
LOG="$C/zyvon-term.log"
FAILED="$C/term-failed"
U_ON="$HOME/.config/zyvon/term-on"
U_OFF="$HOME/.config/zyvon/term-off"
G_ON=/etc/zyvon/term-on
G_OFF=/etc/zyvon/term-off      # 2.0: "off for everyone" (now the default)
BOOT=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null)
WHY=

# On a local text console that this login owns (not su/sudo inside one)?
on_console() {
    [ "${TERM:-}" = linux ] || { WHY="not on a local console (tty1-tty12)"; return 1; }
    T=$(tty 2>/dev/null) || T=
    case $T in
        /dev/tty[1-9]|/dev/tty[1-9][0-9]) VT=${T#/dev/tty} ;;
        *) WHY="not on a local console (tty1-tty12)"; return 1 ;;
    esac
    # logind's mark of this console's own login (su - / sudo -i drop it).
    # Not tty ownership: logind gives the tty back to root when cage ends.
    [ "${XDG_VTNR:-}" = "$VT" ] || { WHY="this console belongs to another login (su/sudo)"; return 1; }
}

usable() {
    on_console || return 1
    if ! command -v cage >/dev/null 2>&1 || ! command -v foot >/dev/null 2>&1; then
        WHY="not installed (sudo apt install cage foot fonts-jetbrains-mono)"; return 1
    fi
    for d in /dev/dri/card*; do
        [ -e "$d" ] && return 0
    done
    WHY="no graphics device (/dev/dri) — e.g. booted with nomodeset"; return 1
}

wanted() {
    case " $(cat /proc/cmdline 2>/dev/null) " in
        *" zyvon.term=0 "*) WHY="off for this boot (zyvon.term=0)"; return 1 ;;
    esac
    [ "${ZYVON_TERM:-}" = 0 ] && { WHY="off (ZYVON_TERM=0)"; return 1; }
    # The plain TTY unless asked for: your own choice first, then the
    # machine's (sudo zyvon-term on --all).
    [ -e "$U_OFF" ] && { WHY="the plain TTY (zyvon-term on opens the modern terminal at login)"; return 1; }
    if [ ! -e "$U_ON" ] && [ ! -e "$G_ON" ]; then
        WHY="the plain TTY (zyvon-term on opens the modern terminal at login)"; return 1
    fi
    if [ -n "$BOOT" ] && [ "$(cat "$FAILED" 2>/dev/null)" = "$BOOT" ]; then
        WHY="it could not start earlier this boot ($LOG)"; return 1
    fi
    return 0
}

# Text size: the console font's own cell (8x16, 12x24 or 16x32, chosen by
# zyvon-console-font), so foot shows the same columns and rows as the TTY.
# JetBrains Mono is 0.6 em wide: a cell W px wide is W/0.6 px of font.
cell() {
    c=$(showconsolefont -i 2>/dev/null)      # 12x24x512
    CW=${c%%x*}; c=${c#*x}; CH=${c%%x*}
    case "$CW$CH" in ''|*[!0-9]*) CW= ;; esac
    if [ -z "$CW" ] || [ "$CW" -lt 8 ]; then
        # As zyvon-console-font picks it: by the screen width.
        CW=8 CH=16
        for f in /sys/class/graphics/fb*/virtual_size; do
            [ -r "$f" ] || continue
            IFS=, read -r w _h < "$f"
            if [ "${w:-0}" -ge 3200 ]; then CW=16 CH=32
            elif [ "${w:-0}" -ge 1900 ]; then CW=12 CH=24
            fi
            break
        done
    fi
    PX=$(awk -v w="$CW" 'BEGIN { printf "%.3f", w / 0.6 }')
}

# Keyboard layout for Wayland (XKB): the layout you have after login
# (zyvon-kb writes it as XKB settings to /etc/default/keyboard.zyvon when
# you log in on a console), else the login layout.
keyboard() {
    XKBLAYOUT='' XKBVARIANT='' XKBOPTIONS='' XKBMODEL=''
    if [ -r /etc/default/keyboard.zyvon ] && [ "$(grep -m1 . /etc/zyvon/keymap 2>/dev/null)" != us ]; then
        . /etc/default/keyboard.zyvon
    elif [ -r /etc/default/keyboard ]; then
        . /etc/default/keyboard
    fi
    L=${XKBLAYOUT##*,}
    [ -n "$L" ] && [ -e "/usr/share/X11/xkb/symbols/$L" ] || { XKBLAYOUT=us XKBVARIANT='' XKBOPTIONS=''; }
    export XKB_DEFAULT_LAYOUT="$XKBLAYOUT"
    [ -n "$XKBVARIANT" ] && export XKB_DEFAULT_VARIANT="$XKBVARIANT"
    [ -n "$XKBOPTIONS" ] && export XKB_DEFAULT_OPTIONS="$XKBOPTIONS"
    [ -n "$XKBMODEL" ] && export XKB_DEFAULT_MODEL="$XKBMODEL"
}

# Run foot in cage on this console. Returns 0 when the user ended it
# (exit / Ctrl+D: the login shell then logs out), 1 when it could not
# start or `zyvon-term plain` asked for the plain console.
run() {
    mkdir -p "$C"
    PLAIN="$C/term-plain-$VT"
    rm -f "$PLAIN"
    if [ -e "${XDG_CONFIG_HOME:-$HOME/.config}/foot/foot.ini" ]; then
        set --
    else
        cell
        set -- -c /etc/zyvon/foot.ini -o "font=JetBrains Mono:pixelsize=$PX" -o "line-height=${CH}px"
    fi
    keyboard
    read -r t0 _ < /proc/uptime
    # -s: Ctrl+Alt+Fn switches consoles; -d: no window decorations;
    # -m last: one screen. SHLVL is reset so the shell inside counts as a
    # new terminal (it shows the logo and tips).
    env -u SHLVL WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 ZYVON_TERM_VT="$VT" \
        cage -s -d -m last -- foot "$@" > "$LOG" 2>&1
    rc=$?
    read -r t1 _ < /proc/uptime
    # The console is the plain one again: clear what cage left.
    printf '\033c'
    if [ -e "$PLAIN" ]; then
        rm -f "$PLAIN"
        echo "Plain console. 'zyvon-term' starts the modern terminal again; 'exit' logs out."
        return 1
    fi
    if [ "$rc" -ne 0 ] && [ "${t1%.*}" -lt $(( ${t0%.*} + 4 )) ]; then
        [ -n "$BOOT" ] && echo "$BOOT" > "$FAILED"
        echo "zyvon-term: the modern terminal could not start — staying on the plain console." >&2
        echo "  Details: $LOG   Stop trying at login: zyvon-term off" >&2
        return 1
    fi
    rm -f "$FAILED"
    return 0
}

case "${1:-start}" in
    auto)
        # The login shells call this on a console login.
        wanted && usable || exit 1
        run
        ;;
    start)
        if [ -n "${ZYVON_TERM_VT:-}" ]; then
            echo "Already in the modern terminal ('zyvon-term plain' leaves it)."; exit 0
        fi
        usable || { echo "zyvon-term: $WHY" >&2; exit 1; }
        run || exit 1
        ;;
    plain)
        [ -n "${ZYVON_TERM_VT:-}" ] || { echo "zyvon-term plain: run it inside the modern terminal." >&2; exit 1; }
        mkdir -p "$C" && : > "$C/term-plain-$ZYVON_TERM_VT"
        # End our foot (an ancestor): cage ends with it and the login shell
        # carries on in the plain console.
        p=$$
        while [ "${p:-1}" -gt 1 ]; do
            if [ "$(cat "/proc/$p/comm" 2>/dev/null)" = foot ]; then
                kill "$p"; exit 0
            fi
            p=$(sed -n 's/^PPid:[[:space:]]*//p' "/proc/$p/status" 2>/dev/null)
        done
        echo "zyvon-term plain: foot not found" >&2; exit 1
        ;;
    on|off)
        if [ "${2:-}" = --all ]; then
            [ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
            rm -f "$G_OFF"
            if [ "$1" = on ]; then : > "$G_ON"; else rm -f "$G_ON"; fi
            echo "Modern console terminal at login: $1 for every user (each user's own zyvon-term on/off still wins)."
        else
            mkdir -p "${U_ON%/*}"
            if [ "$1" = on ]; then rm -f "$U_OFF" "$FAILED"; : > "$U_ON"
            else rm -f "$U_ON"; : > "$U_OFF"; fi
            echo "Modern console terminal at login: $1 (the plain TTY otherwise; zyvon-term opens it once)."
        fi
        ;;
    status)
        echo "zyvon-term $VERSION"
        if wanted; then w=on; else w="off — $WHY"; fi
        echo "At console login: $w"
        if [ -n "${ZYVON_TERM_VT:-}" ]; then
            echo "This terminal: the modern one (console $ZYVON_TERM_VT)"
        elif usable; then
            echo "This console: ready"
        else
            echo "This console: $WHY"
        fi
        ;;
    utf8)
        # Plain console: UTF-8 mode + the zyvon font (the old zyvon-term).
        # Not setupcon --save: that also reloads the login keymap (your
        # layout would go) and the 8x16 font (24/32 would go).
        [ "$(id -u)" = 0 ] || exec sudo -E "$0" "$@"
        for t in 1 2 3 4 5 6; do
            [ -e "/dev/tty$t" ] || continue
            printf '\033%%G' > "/dev/tty$t" 2>/dev/null
            kbd_mode -u -C "/dev/tty$t" 2>/dev/null
        done
        /usr/local/bin/zyvon-console-font 2>/dev/null || \
            setfont /usr/share/consolefonts/zyvon16.psf.gz 2>/dev/null || true
        echo "Console: UTF-8 mode, zyvon font."
        ;;
    -v|--version) echo "zyvon-term $VERSION" ;;
    -h|--help|help) sed -n '2,16s/^# \{0,1\}//p' "$0" ;;
    *) echo "usage: zyvon-term [start|on|off [--all]|plain|status|utf8]" >&2; exit 2 ;;
esac
X

# foot's look: the plain TTY's own — pitch black, the console palette with
# zyvon pink, the console font's cell size (set by zyvon-term) — in
# JetBrains Mono, with a big scrollback. Not
# /etc/xdg/foot/foot.ini: that is foot's own conffile, and changing it
# would make every foot update ask about it.
mkdir -p "$INCLUDES/etc/zyvon"
cat > "$INCLUDES/etc/zyvon/foot.ini" << 'X'
# zyvon OS — foot on the console (started by zyvon-term). Copy it to
# ~/.config/foot/foot.ini to make your own (that file then wins).
[main]
# xterm-256color: understood by every machine you ssh into.
term=xterm-256color
font=JetBrains Mono:size=12
# No border: the text grid sits where the TTY's does.
pad=0x0
# Bold shows as the bright colour, as on the TTY.
bold-text-in-bright=palette-based

[bell]
urgent=no
visual=no

[scrollback]
lines=10000
indicator-position=relative

[cursor]
style=beam
blink=yes
beam-thickness=1.5

[mouse]
hide-when-typing=yes

[colors]
alpha=1.0
# The Linux console's colours (pitch black, VGA palette), magenta = zyvon
# pink as zyvon-console-font sets it on the TTY.
background=000000
foreground=aaaaaa
regular0=000000
regular1=aa0000
regular2=00aa00
regular3=aa5500
regular4=0000aa
regular5=d70a53
regular6=00aaaa
regular7=aaaaaa
bright0=555555
bright1=ff5555
bright2=55ff55
bright3=ffff55
bright4=5555ff
bright5=d70a53
bright6=55ffff
bright7=ffffff
selection-foreground=ffffff
selection-background=8a0736
scrollback-indicator=000000 d70a53
X

# ── zyvon-kb: the console keyboard layout ───────────────
# The login prompt always uses US (/etc/default/keyboard), so a password
# never depends on a layout. The layout chosen in the installer (or with
# zyvon-kb) is loaded by PAM when someone logs in on a console and the
# login layout comes back at logout (pam_exec line in /etc/pam.d/login,
# added by the customize hook and by zyvon-migrate).
cat > "$INCLUDES/usr/local/bin/zyvon-kb" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-kb"
#!/bin/sh
# shellcheck disable=SC3013  # test -nt: dash and bash have it
# zyvon-kb — keyboard layout of the text console.
# The login prompt always uses console-setup's layout from
# /etc/default/keyboard (US), so a password never depends on a layout.
# The layout in /etc/zyvon/keymap (installer, zyvon-kb) is loaded when
# someone logs in on a console and the login layout comes back at logout:
# /etc/pam.d/login runs "zyvon-kb --pam" as root for every console login.
# The layout is compiled once by setupcon from /etc/default/keyboard.zyvon
# (setupcon variant "zyvon") into /var/lib/zyvon/kb-user.kmap.gz.
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 022
KM=/etc/zyvon/keymap
CONF=/etc/default/keyboard.zyvon
LIB=/var/lib/zyvon
UMAP=$LIB/kb-user.kmap.gz
LMAP=$LIB/kb-login.kmap.gz
RUN=/run/zyvon-kb
XKB=/usr/share/X11/xkb
# Layouts without Latin letters also get US (Alt+Shift switches).
NONLATIN=" am ara bd bg by eg ge gr il in iq ir kg kh kz la lk ma mk mm mn mv np pk rs ru sy th tj ua uz "

usage() {
    echo "Usage: zyvon-kb [LAYOUT[:VARIANT] | -l | -h]"
    echo "  zyvon-kb                  show the console layouts"
    echo "  zyvon-kb ee               Estonian after login (et works too)"
    echo "  zyvon-kb de:nodeadkeys    a layout with a variant"
    echo "  zyvon-kb us               US after login too (the default)"
    echo "  zyvon-kb -l               list the layout names"
    echo "The login prompt is always US. Your layout is loaded when you log in"
    echo "on a console (tty1-6) and US comes back when you log out."
}

# Console (kbd) names → XKB layout L and variant V; 1 if unknown.
to_xkb() {
    case $1 in ''|[!a-zA-Z]*|*[!a-zA-Z0-9_.:-]*|*:*:*) return 1 ;; esac
    L=${1%%:*} V=
    case $1 in *:*) V=${1#*:} ;; esac
    case $L in
        et|est) L=ee ;;
        uk) L=gb ;;
        cf) L=ca ;;
        sg|sg-latin1|de_CH|de_CH-latin1) L=ch ;;
        sf|sf-latin1|fr_CH|fr_CH-latin1) L=ch V=${V:-fr} ;;
        jp106) L=jp ;;
        br-abnt|br-abnt2) L=br ;;
        trq) L='tr' ;;
        trf) L='tr' V=${V:-f} ;;
        slovene) L=si ;;
        croat) L=hr ;;
        la-latin1) L=latam ;;
        dvorak) L=us V=${V:-dvorak} ;;
        colemak) L=us V=${V:-colemak} ;;
        *-nodeadkeys) L=${L%%-*} V=${V:-nodeadkeys} ;;
    esac
    # de-latin1, pl2, ru4, cz-qwertz, lt.baltic → de, pl, ru, cz, lt
    [ -f "$XKB/symbols/$L" ] || L=${L%%[-._0-9]*}
    [ -n "$L" ] && [ -f "$XKB/symbols/$L" ] || return 1
    [ -z "$V" ] || grep -qF "xkb_symbols \"$V\"" "$XKB/symbols/$L" || return 1
}

# "Estonian", "German (no dead keys)" from XKB's own list.
desc() {
    if [ -n "$2" ]; then
        sed -n "/^! variant/,/^! /s/^  $2  *$1: //p" "$XKB/rules/base.lst" 2>/dev/null | head -n1
    else
        sed -n "/^! layout/,/^! /s/^  $1  *//p" "$XKB/rules/base.lst" 2>/dev/null | head -n1
    fi
}

name() {   # ee (Estonian)
    d=$(desc "$1" "$2")
    echo "$1${2:+:$2}${d:+ ($d)}"
}

# compile VARIANT FILE: setupcon reads /etc/default/keyboard[.VARIANT].
compile() {
    mkdir -p "$LIB" || return 1
    rm -f "$2.new"
    if HOME=/nonexistent setupcon --save-keyboard "$2.new" ${1:+"$1"} >/dev/null 2>&1 \
        && [ -s "$2.new" ]; then
        mv -f "$2.new" "$2"
    else
        rm -f "$2.new"
        return 1
    fi
}

# setupcon config for L/V, then the compiled keymap.
build() {
    LL=$L VV=$V OO=
    case $NONLATIN in *" $L "*) LL="us,$L" VV=",$V" OO=grp:alt_shift_toggle ;; esac
    cat > "$CONF.new" << C || return 1
# Console layout after login, written by zyvon-kb (setupcon variant
# "zyvon"). The login prompt uses /etc/default/keyboard.
XKBMODEL="pc105"
XKBLAYOUT="$LL"
XKBVARIANT="$VV"
XKBOPTIONS="$OO"
BACKSPACE="guess"
CHARMAP="UTF-8"
C
    mv -f "$CONF.new" "$CONF" && compile zyvon "$UMAP"
}

# The chosen layout; 1 when it is US (nothing to load).
chosen() {
    K=
    [ -r "$KM" ] && read -r K < "$KM"
    case $K in ''|us) return 1 ;; esac
}

# The installer only writes /etc/zyvon/keymap: build the rest once.
ready() {
    if [ ! -s "$CONF" ] || [ "$KM" -nt "$CONF" ]; then
        to_xkb "$K" && build
    elif [ ! -s "$UMAP" ] || [ "$CONF" -nt "$UMAP" ]; then
        compile zyvon "$UMAP"
    fi
}

# Put the login layout back: the keymap console-setup loads at boot.
restore() {
    B=$(sed -n "s/^loadkeys '\([^']*\)'.*/\1/p" /etc/console-setup/cached_setup_keyboard.sh 2>/dev/null | head -n1)
    if [ -z "$B" ] || [ ! -s "$B" ]; then
        B=$LMAP
        if [ ! -s "$B" ] || [ /etc/default/keyboard -nt "$B" ]; then
            compile "" "$B" || return 1
        fi
    fi
    loadkeys -q -C "$1" "$B" >/dev/null 2>&1
}

# Is a VT session still using the layout? (marker holds a session pid)
in_use() {
    for f in "$RUN"/tty*; do
        [ -f "$f" ] || continue
        p=
        read -r p < "$f"
        [ -n "$p" ] && [ -d "/proc/$p" ] && return 0
        rm -f "$f"
    done
    return 1
}

# The console this command was typed on (through sudo's pty): sets VT
# and VTSID from the first ancestor whose terminal is tty1-63.
caller_vt() {
    p=$$ n=0
    while [ "$p" -gt 1 ] && [ $n -lt 10 ]; do
        st=
        read -r st < "/proc/$p/stat" 2>/dev/null || return 1
        # shellcheck disable=SC2086
        set -- ${st##*) }
        # $1 state, $2 ppid, $3 pgrp, $4 session, $5 tty_nr
        if [ $(($5 >> 8)) = 4 ] && [ $(($5 & 255)) -ge 1 ] && [ $(($5 & 255)) -le 63 ]; then
            VT=tty$(($5 & 255)) VTSID=$4
            [ -c "/dev/$VT" ]
            return
        fi
        p=$2 n=$((n + 1))
    done
    return 1
}

# Console logins only; nothing to do (US, no layout loaded) costs no
# program start.
pam() {
    t=${PAM_TTY#/dev/}
    case $t in tty[1-9]|tty[1-5][0-9]|tty6[0-3]) ;; *) return 0 ;; esac
    [ -c "/dev/$t" ] || return 0
    case ${PAM_TYPE:-} in
        open_session)
            chosen || return 0
            [ "$(id -u)" = 0 ] && ready || return 0
            loadkeys -q -C "/dev/$t" "$UMAP" >/dev/null 2>&1 || return 0
            mkdir -p "$RUN" && echo "$PPID" > "$RUN/$t"
            ;;
        close_session)
            [ -e "$RUN/$t" ] && [ "$(id -u)" = 0 ] || return 0
            rm -f "$RUN/$t"
            in_use || restore "/dev/$t"
            ;;
    esac
    return 0
}

show() {
    # shellcheck source=/dev/null
    LOGIN=$(XKBLAYOUT='' XKBVARIANT=''; . /etc/default/keyboard 2>/dev/null; echo "${XKBLAYOUT:-us}:$XKBVARIANT")
    v=${LOGIN#*:}
    case $v in *[!,]*) ;; *) v='' ;; esac
    echo "Login prompt: $(name "${LOGIN%%:*}" "$v")"
    if chosen && to_xkb "$K"; then
        echo "After login:  $(name "$L" "$V")"
        grep -qs 'zyvon-kb --pam' /etc/pam.d/login || \
            echo "Not active: /etc/pam.d/login has no zyvon-kb line (sudo zyvon-migrate adds it)."
    elif [ -n "$K" ] && [ "$K" != us ]; then
        echo "After login:  $K (unknown layout, not loaded)"
    else
        echo "After login:  the same"
    fi
}

case ${1:-} in
    '') show; exit 0 ;;
    -h|--help|help) usage; exit 0 ;;
    -l|--list)
        # "et" means Estonian here (as in the installer), not XKB's Amharic.
        sed -n '/^! layout/,/^! /{/^  et /d;s/^  \([^ ]\)/\1/p}' "$XKB/rules/base.lst"
        exit 0 ;;
    --pam) pam; exit 0 ;;
    -*) echo "zyvon-kb: unknown option: $1" >&2; usage >&2; exit 2 ;;
esac
[ $# = 1 ] || { usage >&2; exit 2; }
if ! to_xkb "$1"; then
    echo "zyvon-kb: unknown layout: $1 (zyvon-kb -l lists them)" >&2
    exit 2
fi
[ "$(id -u)" = 0 ] || exec sudo "$0" "$1"

mkdir -p /etc/zyvon "$LIB" || exit 1
VT='' VTSID=''
caller_vt || VT=
if [ "$L" = us ] && [ -z "$V" ]; then
    echo us > "$KM"
    rm -f "$CONF" "$UMAP"
    for f in "$RUN"/tty*; do
        [ -f "$f" ] || continue
        restore "/dev/${f##*/}" || { [ -n "$VT" ] && restore "/dev/$VT"; }
        rm -f "$RUN"/tty*
        break
    done
    echo "After login: us (the same as the login prompt)."
    exit 0
fi
echo "$L${V:+:$V}" > "$KM.new" && mv -f "$KM.new" "$KM" || exit 1
if ! build; then
    echo "zyvon-kb: could not build the keymap for $L${V:+:$V} (setupcon failed)" >&2
    exit 1
fi
if [ -n "$VT" ] && loadkeys -q -C "/dev/$VT" "$UMAP" >/dev/null 2>&1; then
    mkdir -p "$RUN" && echo "$VTSID" > "$RUN/$VT"
    echo "After login: $(name "$L" "$V"), active now. The login prompt stays US."
else
    echo "After login: $(name "$L" "$V"), from your next console login. The login prompt stays US."
fi
X

# ── Autostart config system ──────────────────────────────
mkdir -p "$INCLUDES/etc/zyvon/autostart.d" "$INCLUDES/etc/skel/.config/zyvon/autostart.d"
cat > "$INCLUDES/etc/zyvon/autostart.d/10-welcome.sh" << 'X'
# zyvon autostart — the logo, in every new terminal (bash/fish).
# POSIX syntax so it works both sourced from bash and run via sh from fish.
# Hidden only by the user's own choice: `zyvon-logo off`.
case "$-${ZYVON_AUTOSTART:-}" in
    *i*|*1) : ;;
    *) return 0 2>/dev/null || exit 0 ;;
esac
if [ ! -e "$HOME/.config/zyvon/logo-off" ]; then
    if command -v fastfetch >/dev/null 2>&1; then
        fastfetch
    elif [ -x /usr/local/bin/zyvon-fetch ]; then
        /usr/local/bin/zyvon-fetch
    fi
fi
X
chmod +x "$INCLUDES/etc/zyvon/autostart.d/10-welcome.sh"

cat > "$INCLUDES/etc/zyvon/autostart.d/20-tips.sh" << 'X'
# zyvon autostart — the login tips (/etc/zyvon/tips). Off for one user:
# `zyvon-tips off`; off for everyone: `sudo zyvon-tips off --all`.
case "$-${ZYVON_AUTOSTART:-}" in
    *i*|*1) : ;;
    *) return 0 2>/dev/null || exit 0 ;;
esac
if [ ! -e "$HOME/.config/zyvon/tips-off" ] && [ ! -e /etc/zyvon/tips-off ] \
   && [ ! -e "$HOME/.hushlogin" ]; then
    cat /etc/zyvon/tips 2>/dev/null
    # On the USB stick
    if [ -d /run/live/medium ] && [ -d /sys/firmware/efi ]; then
        printf '%s\n' "  zyvon is on this PC's disk, but the PC does not start it any more (after a" \
            "  BIOS update, say):  sudo zyvon-boot-tune efi --repair" ""
    fi
fi
X
chmod +x "$INCLUDES/etc/zyvon/autostart.d/20-tips.sh"

# zyvon-tips / zyvon-logo: switch the login tips and the logo on or off.
cat > "$INCLUDES/usr/local/bin/zyvon-tips" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-tips"
#!/bin/sh
# zyvon OS — login tips on/off.
#   zyvon-tips             show the tips now
#   zyvon-tips off|on      for you
#   sudo zyvon-tips off|on --all   for every user
U="$HOME/.config/zyvon/tips-off"; G=/etc/zyvon/tips-off
case "${1:-}" in
    "") cat /etc/zyvon/tips; exit 0 ;;
    off|on) ;;
    -h|--help) sed -n '2,5s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "usage: zyvon-tips [on|off] [--all]" >&2; exit 2 ;;
esac
if [ "${2:-}" = --all ]; then
    [ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
    if [ "$1" = off ]; then : > "$G"; else rm -f "$G"; fi
    echo "Login tips: $1 for every user."
else
    if [ "$1" = off ]; then mkdir -p "${U%/*}" && : > "$U"; else rm -f "$U"; fi
    echo "Login tips: $1."
    [ "$1" = on ] && [ -e "$G" ] && echo "(they are still off for everyone: sudo zyvon-tips on --all)"
fi
exit 0
X
cat > "$INCLUDES/usr/local/bin/zyvon-logo" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvon-logo"
#!/bin/sh
# zyvon OS — the logo shown in every new terminal.
#   zyvon-logo           show it now
#   zyvon-logo off|on    hide / show it in new terminals (for you)
F="$HOME/.config/zyvon/logo-off"
case "${1:-}" in
    "") if command -v fastfetch >/dev/null 2>&1; then exec fastfetch; else exec zyvon-fetch; fi ;;
    off) mkdir -p "${F%/*}" && : > "$F"; echo "Logo: off in new terminals (zyvon-logo on brings it back)." ;;
    on) rm -f "$F"; echo "Logo: on." ;;
    -h|--help) sed -n '2,4s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "usage: zyvon-logo [on|off]" >&2; exit 2 ;;
esac
X

# ── First-boot setup service ────────────────────────────────
cat > "$INCLUDES/opt/zyvon/setup.sh" << 'X'; chmod +x "$INCLUDES/opt/zyvon/setup.sh"
#!/bin/sh
# zyvon first-boot setup: user, default shell, AUR tooling.
# Shell follows the edition: 4 -> fish, 1/2/3 -> bash.
SHELL_BIN=/bin/bash
case "$(. /etc/os-release 2>/dev/null; echo "$VARIANT_ID")" in
    edition-4) SHELL_BIN=/usr/bin/fish ;;
esac
# The live account (zyvon / zyvon) only belongs on a system with no real
# user: an installed machine has the installer's user, and the installer
# removed zyvon there — never bring it back.
OTHER_USERS=$(getent passwd | awk -F: '$3 >= 1000 && $3 < 60000 && $1 != "zyvon"' | wc -l)
if [ "$OTHER_USERS" = 0 ] && ! id zyvon >/dev/null 2>&1; then
    useradd -m -s "$SHELL_BIN" -G sudo,netdev,video zyvon
    echo "zyvon:zyvon" | chpasswd
fi
# Sync /etc/skel into the live user + root homes (bashrc, ...) in case the
# live overlay or a pre-existing home is missing them.
if id zyvon >/dev/null 2>&1 && [ -d /home/zyvon ]; then
    cp -r /etc/skel/. /home/zyvon/ 2>/dev/null || true
    chown -R zyvon:zyvon /home/zyvon 2>/dev/null || true
fi
cp -f /etc/skel/.bashrc /root/.bashrc 2>/dev/null || true
chsh -s "$SHELL_BIN" root 2>/dev/null || true
# No extra Python deps are needed at first boot.
# AUR helpers (yay/paru) need the unversioned libalpm.so symlink — Debian
# only ships libalpm.so.15 — and an initialized pacman db directory.
# This runs during boot: check the link first (libalpm-dev ships it), then
# the usual places; walk all of /usr/lib (17k entries) only as a last try.
if [ ! -e /usr/lib/x86_64-linux-gnu/libalpm.so ]; then
    ALPM=
    for f in /usr/lib/x86_64-linux-gnu/libalpm.so.* /usr/lib/libalpm.so.*; do
        [ -e "$f" ] && { ALPM=$f; break; }
    done
    [ -n "$ALPM" ] || ALPM=$(find /usr/lib -name 'libalpm.so.*' 2>/dev/null | head -1)
    if [ -n "$ALPM" ] && [ ! -e "${ALPM%.so.*}.so" ]; then
        ln -sf "$ALPM" /usr/lib/x86_64-linux-gnu/libalpm.so
    fi
fi
mkdir -p /var/lib/pacman/local /var/lib/pacman/sync
[ -f /var/lib/pacman/local/ALPM_DB_VERSION ] || echo 9 > /var/lib/pacman/local/ALPM_DB_VERSION
# AUR: if mist isn't installed yet, prefer the vendored trixie build
# (vendor/mist/mist) so AUR tooling works even when the makedeb repo is
# down; the repo install is only an upgrade path.
if ! command -v mist >/dev/null 2>&1; then
    if [ -f /opt/zyvon/vendor/mist/mist ]; then
        cp -f /opt/zyvon/vendor/mist/mist /usr/local/bin/mist
        chmod +x /usr/local/bin/mist
    fi
fi
if ! command -v mist >/dev/null 2>&1; then
    echo "  [*] Retrying mist install (AUR support)..."
    wget -qO- --timeout=10 'https://proget.makedeb.org/releases/makedeb/makedeb.pub' 2>/dev/null | \
        gpg --dearmor > /usr/share/keyrings/makedeb-archive-keyring.gpg 2>/dev/null || true
    if [ -s /usr/share/keyrings/makedeb-archive-keyring.gpg ]; then
        echo 'deb [signed-by=/usr/share/keyrings/makedeb-archive-keyring.gpg arch=all] https://proget.makedeb.org makedeb main' \
            > /etc/apt/sources.list.d/makedeb.list
        apt-get update -qq 2>/dev/null || true
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq mist 2>/dev/null || true
    fi
fi
if command -v mist >/dev/null 2>&1; then
    echo "  [ok] AUR ready: mist install <package>"
else
    echo "  [ok] AUR available via: pacman -S <aur-package> (makedeb)"
fi
systemctl disable zyvon-setup.service 2>/dev/null || true
X

# Systemd service
mkdir -p "$INCLUDES/etc/systemd/system/multi-user.target.wants"
cat > "$INCLUDES/etc/systemd/system/zyvon-setup.service" << 'X'
[Unit]
Description=zyvon first boot setup
After=network.target
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/opt/zyvon/setup.sh
[Install]
WantedBy=multi-user.target
X
ln -sf /etc/systemd/system/zyvon-setup.service "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvon-setup.service"

# Hostname + hosts (no live-config: we set both ourselves)
echo "zyvon" > "$INCLUDES/etc/hostname"
cat > "$INCLUDES/etc/hosts" << 'X'
127.0.0.1	localhost
127.0.1.1	zyvon

# The following lines are desirable for IPv6 capable hosts
::1		localhost ip6-localhost ip6-loopback
ff02::1		ip6-allnodes
ff02::2		ip6-allrouters
X

# ── Hooks ───────────────────────────────────────────────
mkdir -p config/hooks/normal
cat > config/hooks/normal/9999-zyvon-customize.hook.chroot << 'HOOK'
#!/bin/bash
echo "⚡ Customizing zyvon OS..."

# ── Console keymap: make console-setup own it ─────────────
# On Debian 13 the console keymap comes only from console-setup: at boot
# keyboard-setup.service loads the keymap compiled (ckbcomp) from
# /etc/default/keyboard. There is no systemd-vconsole-setup and kbd ships
# no keymap files, so /etc/vconsole.conf and `loadkeys <name>` do nothing.
echo "  [*] Setting console keymap (us at login, localized after login)..."
mkdir -p /etc/default
# The LOGIN console must be a predictable, dead-key-free layout (US/POSIX)
# so the password prompt can never be scrambled by a regional keymap.
# The user's layout (/etc/zyvon/keymap) is loaded after login by
# `zyvon-kb --pam` (below) and undone at logout.
cat > /etc/default/keyboard << 'KB'
XKBMODEL="pc105"
XKBLAYOUT="us"
XKBVARIANT=""
XKBOPTIONS=""
BACKSPACE="guess"
KB
# Console font for console-setup too (FONT= overrides FONTFACE/FONTSIZE).
if [ -f /etc/default/console-setup ]; then
    sed -i '/^FONT=/d' /etc/default/console-setup
    echo 'FONT="zyvon16.psf.gz"' >> /etc/default/console-setup
fi
# Regenerate the console keymap cache from the XKB layout above. Only
# save it: in this chroot a plain --save would also load the keymap and
# font on whatever console /dev/console is (the build machine's).
if command -v setupcon >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive setupcon --force --save-only 2>/dev/null || true
    # console-setup.service redoes all of that at boot (setupcon --save:
    # ckbcomp in perl, before zyvon-console-font and so before the login
    # prompt) unless the cache is strictly newer than these two files. The
    # squashfs gives every file written during the build the same mtime, so
    # on the live system it never was. Date the two inputs back instead.
    # Anything that edits them later gets a new mtime: rebuilt as before.
    touch -d '2000-01-01 00:00:00 UTC' /etc/default/keyboard /etc/default/console-setup 2>/dev/null || true
fi
# Console logins: PAM loads the user's layout and puts US back at logout.
if [ -f /etc/pam.d/login ] && ! grep -q 'zyvon-kb --pam' /etc/pam.d/login; then
    if grep -q '^@include common-session$' /etc/pam.d/login; then
        sed -i '/^@include common-session$/a session    optional   pam_exec.so quiet /usr/local/bin/zyvon-kb --pam' /etc/pam.d/login
    else
        echo 'session    optional   pam_exec.so quiet /usr/local/bin/zyvon-kb --pam' >> /etc/pam.d/login
    fi
fi

# ── AUR support: makedeb + mist (install AUR packages on Debian) ──
# makedeb is vendored (vendor/makedeb/*.deb + a trixie-built makedeb-rs);
# mist is vendored as a trixie-built binary too (vendor/mist/mist), so AUR
# tooling never depends on the makedeb repo (proget.makedeb.org) being up.
echo "  [*] Setting up AUR support (makedeb + mist)..."
# AUR helpers (yay/paru) link against the unversioned libalpm.so via cgo.
# Debian only ships libalpm.so.15 in the runtime package, so create the
# Arch-style symlink — without it, yay builds but fails to start with
# "libalpm.so: cannot open shared object file".
ALPM=$(find /usr/lib -name 'libalpm.so.*' 2>/dev/null | head -1)
if [ -n "$ALPM" ] && [ ! -e "${ALPM%.so.*}.so" ] && [ ! -e /usr/lib/x86_64-linux-gnu/libalpm.so ]; then
    ln -sf "$ALPM" /usr/lib/x86_64-linux-gnu/libalpm.so
    echo "  [✓] libalpm.so symlink for AUR helpers"
fi
# ...and give ALPM a database to open: AUR helpers initialize a pacman
# handle even though apt is the real backend, and fail with
# "Failed to create database" / "newer/older format" unless the local db
# exists with the ALPM_DB_VERSION marker (9 for pacman 7.x).
mkdir -p /var/lib/pacman/local /var/lib/pacman/sync
[ -f /var/lib/pacman/local/ALPM_DB_VERSION ] || echo 9 > /var/lib/pacman/local/ALPM_DB_VERSION
VENDOR_DEB=$(find /opt/zyvon/vendor/makedeb -name '*.deb' 2>/dev/null | head -1)
if [ -n "$VENDOR_DEB" ] && ! command -v makedeb >/dev/null 2>&1; then
    # --force-overwrite: Debian's makepkg (a pacman dep) also ships
    # /etc/makepkg.conf; makedeb's version is a compatible superset.
    DEBIAN_FRONTEND=noninteractive dpkg -i --force-overwrite "$VENDOR_DEB" 2>/dev/null || true
    DEBIAN_FRONTEND=noninteractive apt-get install -y -f -qq 2>/dev/null || true
fi
# The vendored .deb is a bullseye build whose makedeb-rs links
# libapt-pkg.so.6.0 — trixie ships .7.0. Replace it with a binary built
# from source against trixie's apt (vendor/makedeb/makedeb-rs).
VENDOR_RS=/opt/zyvon/vendor/makedeb/makedeb-rs
if [ -f "$VENDOR_RS" ] && [ -f /usr/share/makedeb/makedeb-rs ]; then
    cp -f "$VENDOR_RS" /usr/share/makedeb/makedeb-rs
    chmod +x /usr/share/makedeb/makedeb-rs
    echo "  [✓] makedeb-rs replaced with trixie build"
fi
# Install the vendored mist binary (built from source against trixie's apt
# so it links libapt-pkg.so.7.0). The repo install below is only an upgrade
# path for when proget.makedeb.org is online.
if ! command -v mist >/dev/null 2>&1 && [ -f /opt/zyvon/vendor/mist/mist ]; then
    cp -f /opt/zyvon/vendor/mist/mist /usr/local/bin/mist
    chmod +x /usr/local/bin/mist
    echo "  [✓] mist installed from vendored trixie build"
fi
# Try the makedeb repo for mist (may be offline; setup.sh retries on first boot).
if ! command -v mist >/dev/null 2>&1; then
    wget -qO- --timeout=10 'https://proget.makedeb.org/releases/makedeb/makedeb.pub' 2>/dev/null | \
        gpg --dearmor > /usr/share/keyrings/makedeb-archive-keyring.gpg 2>/dev/null || true
    if [ -s /usr/share/keyrings/makedeb-archive-keyring.gpg ]; then
        echo 'deb [signed-by=/usr/share/keyrings/makedeb-archive-keyring.gpg arch=all] https://proget.makedeb.org makedeb main' \
            > /etc/apt/sources.list.d/makedeb.list
        apt-get update -qq 2>/dev/null || true
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq mist 2>/dev/null || true
    fi
fi
if command -v makedeb >/dev/null 2>&1; then echo "  [✓] makedeb installed"; else echo "  [!] makedeb install failed"; fi
if command -v mist >/dev/null 2>&1; then echo "  [✓] mist installed (AUR ready)"; else echo "  [!] mist not available (AUR still works via pacman -S)"; fi

# ── Fix makepkg.conf architecture for AUR builds ──────────
# Debian's pacman-package-manager ships CARCH="$(uname -p)" — but Debian
# kernels report "unknown" for uname -p (Arch's report x86_64), so makedeb
# rejects every AUR PKGBUILD with arch=('x86_64'):
#   "yay is not available for the 'amd64' architecture."
# makepkg's canonical arch comes from uname -m; use that instead.
if [ -f /etc/makepkg.conf ]; then
    sed -i 's|CARCH="\$(uname -p)"|CARCH="$(uname -m)"|' /etc/makepkg.conf
    sed -i 's|CHOST="\$(uname -p)-pc-linux-gnu"|CHOST="$(uname -m)-pc-linux-gnu"|' /etc/makepkg.conf
    grep -q 'CARCH="\$(uname -m)"' /etc/makepkg.conf && echo "  [✓] makepkg.conf CARCH fixed (uname -m)" || echo "  [!] makepkg.conf CARCH patch did not apply"
fi

# ── Fast boot + low idle RAM tweaks ─────────────────────
echo "  [*] Applying boot-speed + RAM tweaks..."
# systemctl needs dbus, which doesn't exist inside a build chroot — masking
# is just a symlink to /dev/null, so do that directly.
# NOTE: apt-daily.timer / apt-daily-upgrade.timer are KEPT enabled — zyvon
# OS updates through apt, so background update checks are desired.
for unit in systemd-networkd-wait-online.service \
            NetworkManager-wait-online.service \
            ModemManager.service \
            man-db.timer \
            cron.service \
            wpa_supplicant.service \
            e2scrub_all.timer e2scrub_reap.service \
            systemd-tmpfiles-clean.timer; do
    ln -sf /dev/null "/etc/systemd/system/$unit"
done
# Raise systemd's default timeout (older/slow disks) and keep quiet boot.
mkdir -p /etc/systemd/system.conf.d
printf '[Manager]\nDefaultTimeoutStartSec=45s\nDefaultTimeoutStopSec=20s\n' > /etc/systemd/system.conf.d/zyvon.conf

# Cap journald's RAM usage (live sessions run journald in tmpfs).
mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nRuntimeMaxUse=16M\nRuntimeMaxFileSize=8M\nSystemMaxUse=64M\n' > /etc/systemd/journald.conf.d/zyvon.conf

# One SSH agent per user (openssh-client's ssh-agent.socket; its postinst
# enables it, made sure here): /etc/profile.d/zyvon-ssh-agent.sh points
# every login at it.
if [ -f /usr/lib/systemd/user/ssh-agent.socket ]; then
    mkdir -p /etc/systemd/user/sockets.target.wants
    ln -sf /usr/lib/systemd/user/ssh-agent.socket /etc/systemd/user/sockets.target.wants/ssh-agent.socket
fi

# Keep all six virtual terminals (getty is ~3MB each, but users expect
# Ctrl+Alt+F1..F6 to work — an earlier 2-getty experiment was reverted).
mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=6\n' > /etc/systemd/logind.conf.d/zyvon.conf

# ── Networking: systemd-networkd + resolved (no NM/dbus bloat) ──
echo "  [*] Enabling systemd-networkd + resolved..."
# live-config is gone, so purge it (and the dbus daemon family it dragged
# in) and replace the system bus with the lighter/faster dbus-broker.
# Order matters a lot here:
#  - installing dbus-broker first keeps systemd-resolved's dependency graph
#    satisfiable, but the purge still removes both (dbus-broker depends on
#    dbus-system-bus-common, resolved on a system bus), so both are
#    reinstalled afterwards with no recommends (that would pull dbus back).
# Remember which driver-group packages this edition's package list brought
# in: the dbus purge removes them, and only those come back below (the
# Server edition has no audio/Bluetooth group, so it gets none of them).
DRV_BACK=""
for p in bluez wireplumber pipewire pipewire-pulse alsa-utils; do
    dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q ' installed$' && DRV_BACK="$DRV_BACK $p"
done
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq dbus-broker 2>/dev/null || true
DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq \
    live-config live-config-systemd live-config-doc \
    dbus dbus-bin dbus-daemon dbus-session-bus-common dbus-system-bus-common \
    2>/dev/null || true
apt-get autoremove -y -qq 2>/dev/null || true
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    dbus-broker systemd-resolved 2>/dev/null || true
# The dbus purge above also removed the driver-group packages that hard-
# depend on dbus (bluez, wireplumber, pipewire-pulse). Reinstall the ones
# this edition had (DRV_BACK) so the installer's offline driver selection
# actually has them to keep. bluez pulls the `dbus` package back as a
# dependency — that's fine: the dbus.service symlink below still points at
# dbus-broker, so the heavyweight dbus-daemon never runs (binaries on disk
# only, zero RAM cost).
# shellcheck disable=SC2086 # DRV_BACK is a word list
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    $DRV_BACK polkitd pkexec 2>/dev/null || true
# shellcheck disable=SC2086
apt-mark manual $DRV_BACK polkitd pkexec 2>/dev/null || true
# polkit is D-Bus activated (trixie's polkit.service has no [Install]):
# dbus-broker starts it the first time something asks, so it is not
# started at boot (zyvon-boot-tune removes an older wants link).

# ── Console keymap/font tools must survive autoremove ────────
# `kbd` (loadkeys, setfont) and console-setup (setupcon, ckbcomp, the
# boot keymap cache) are sometimes marked auto and stripped by the
# autoremove above; without them the console keeps the kernel's built-in
# keymap and font. Reinstall them explicitly and mark them
# manually-installed so a later autoremove won't take them.
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    kbd console-setup console-setup-linux keyboard-configuration 2>/dev/null || true
apt-mark manual kbd console-setup console-setup-linux keyboard-configuration 2>/dev/null || true
# Keep a real file at /etc/vconsole.conf (KEYMAP=us, FONT=zyvon16) for
# tools that read it; nothing loads it at boot on Debian 13.
if [ -L /etc/vconsole.conf ]; then
    rm -f /etc/vconsole.conf
fi
printf 'KEYMAP=us\nFONT=zyvon16\n' > /etc/vconsole.conf
# Also stop Debian's tmpfiles rule (usr/lib/tmpfiles.d/debian.conf) from
# re-symlinking /etc/vconsole.conf to /etc/default/keyboard at boot; an
# /etc/tmpfiles.d file with the SAME name shadows it entirely.
mkdir -p /etc/tmpfiles.d
cat > /etc/tmpfiles.d/debian.conf << 'TC'
# zyvon: shadows Debian's debian.conf — keeps the console keymap instead
# of re-symlinking /etc/vconsole.conf to /etc/default/keyboard.
L /run/shm - - - - /dev/shm
d /run/sendsigs.omit.d 0755 root root -
d /run/lock 1777 root root -
L+ /etc/mtab - - - - ../proc/self/mounts
L+ /etc/default/locale - - - - ../locale.conf
f /etc/vconsole.conf 0644 root root - KEYMAP=us\nFONT=zyvon16\n
TC
# dbus-broker does not ship a dbus.socket unit (the purged dbus package owned
# it) and without it the broker can never be socket-activated — logins would
# stall ~25s in pam_systemd. Ship our own socket unit and enable it.
cat > /etc/systemd/system/dbus.socket << 'SOCK'
[Unit]
Description=D-Bus System Message Bus Socket
Documentation=man:dbus-broker-launch(1)
Before=sockets.target

[Socket]
ListenStream=/run/dbus/system_bus_socket
SocketMode=0666
Accept=no

[Install]
WantedBy=sockets.target
SOCK
ln -sf /usr/lib/systemd/system/dbus-broker.service /etc/systemd/system/dbus.service
ln -sf /etc/systemd/system/dbus.socket /etc/systemd/system/sockets.target.wants/dbus.socket
ln -sf /lib/systemd/system/systemd-networkd.service /etc/systemd/system/multi-user.target.wants/systemd-networkd.service
ln -sf /lib/systemd/system/systemd-networkd.socket /etc/systemd/system/sockets.target.wants/systemd-networkd.socket
ln -sf /lib/systemd/system/systemd-resolved.service /etc/systemd/system/multi-user.target.wants/systemd-resolved.service
ln -sf /lib/systemd/system/systemd-resolved.socket /etc/systemd/system/sockets.target.wants/systemd-resolved.socket

# ── No display managers on a server distro ─────────────────
# zyvon OS boots to a console TTY only; purge any display manager that
# could sneak in through dependency chains (lightdm, gdm3, sddm, xdm).
echo "  [*] Purging display managers..."
DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq \
    lightdm lightdm-gtk-greeter gdm3 sddm xdm 2>/dev/null || true
apt-get autoremove -y -qq 2>/dev/null || true
rm -f /etc/systemd/system/display-manager.service
mkdir -p /etc/systemd/network
cat > /etc/systemd/network/10-wired.network << 'NET'
[Match]
Type=ether

[Network]
DHCP=yes

[DHCP]
RouteMetric=10
NET
# Virtual links also have Type=ether, so without this the rule above grabs
# container veths (Docker, Podman, LXC, nspawn) and VM taps, runs DHCP on
# them and pulls them out of their bridge: containers can't reach each
# other. This file sorts first and makes networkd leave them alone.
cat > /etc/systemd/network/05-zyvon-virtual.network << 'NET'
# zyvon: container and VM links belong to the tool that made them.
[Match]
Name=veth* docker* br-???????????? virbr* vnet* tap* lxc* lxcbr* podman* cni* ve-* vb-* vz-* flannel* cali* vxlan*

[Link]
Unmanaged=yes
NET
ln -sf /run/systemd/resolve/stub-resolv.conf /etc/resolv.conf

# ── Ensure resolv.conf at boot ─────────────────────────────
# live-build empties /etc/resolv.conf after the chroot hooks, so the
# symlink above does not survive into the image. Put it back at every boot
# (also when a program has replaced it), so that tools that read resolv.conf
# directly see the stub. libnss-resolve already handles most lookups. A line
# for systemd-tmpfiles, which runs anyway: a service of its own held up the
# whole boot. (10-: before systemd's own line for the same file.)
cat > /etc/tmpfiles.d/10-zyvon-resolv.conf << 'TMPF'
# zyvon OS: names are looked up by systemd-resolved
L+! /etc/resolv.conf - - - - ../run/systemd/resolve/stub-resolv.conf
TMPF

# ── NO autologin ──────────────────────────────────────────
# live-config ships a systemd generator that auto-logs the live user in on
# tty1-6. zyvon OS is a server distro — always ask for credentials.
echo "  [*] Removing live-config tty autologin generator..."
rm -f /lib/systemd/system-generators/live-config-getty-generator

# ── Serial console: use the same TERM as the VGA console ──
# serial-getty@.service defaults to TERM=vt220, which made the shell's
# prompt rendering unreliable (glitched prompts / wedged line editor on
# some clients). TERM=linux gives the plain ASCII prompt everywhere.
mkdir -p /etc/systemd/system/serial-getty@.service.d
printf '[Service]\nEnvironment=TERM=linux\n' > /etc/systemd/system/serial-getty@.service.d/term.conf
# Installed systems boot with console=ttyS0, so systemd starts a serial login
# on every machine. Most laptops have only a placeholder ttyS0 with no UART
# behind it: agetty then fails ("failed to get terminal attributes") and is
# restarted every 10s forever. Only start it when the port really answers
# (QEMU's emulated UART does, so serial login in test VMs keeps working).
cat > /etc/systemd/system/serial-getty@.service.d/zyvon-present.conf << 'GETTY'
[Service]
# zyvon: no login prompt on serial ports that are not really there
ExecCondition=/bin/sh -c 'exec stty -F /dev/%I >/dev/null 2>&1'
GETTY

# ── tty1: reliable plain-console login ──────────────────
# tty1 always logs in via the plain Linux console. fbterm's keyboard input
# is broken on modern kernels (keystrokes scramble into wrong Unicode), so
# it must never sit in front of the login prompt. The console runs in UTF-8
# mode with a Unicode-capable font so the zyvon logo renders correctly.
echo "  [*] tty1 -> plain console (UTF-8, unicode font, cursor on)..."
cat > /usr/local/bin/zyvon-getty << 'GTY'
#!/bin/sh
# zyvon tty1 launcher: plain agetty. A login prompt must ALWAYS work,
# so no fancy framebuffer terminal sits in front of it. (fbterm input is
# broken on modern kernels — use the plain console instead.)
TTY="${1:-tty1}"
# Cursor: show it and blink it (\e[?25h = show, \e[?12h = blink). gpm
# draws its own mouse pointer on top of the console.
printf '\033[?25;12h' > "/dev/$TTY" 2>/dev/null || true
exec /sbin/agetty --noclear --login-program /bin/login "$TTY" 115200 linux
GTY
chmod +x /usr/local/bin/zyvon-getty
mkdir -p /etc/systemd/system/getty@tty1.service.d
cat > /etc/systemd/system/getty@tty1.service.d/zyvon-getty.conf << 'DROP'
[Service]
ExecStart=
ExecStart=-/usr/local/bin/zyvon-getty %I
DROP

# ── Console mouse (gpm) + cursor blink ──
# gpm gives the plain console a mouse pointer, drag-select and middle-click
# paste on every VT. The service is the classic sysv one (enabled here).
echo "  [*] Enabling console mouse (gpm) + cursor blink..."
if command -v gpm >/dev/null 2>&1; then
    cat > /etc/default/gpm << 'GPMDEF'
# zyvon OS: console mouse daemon, enabled on every VT.
ENABLED=true
GPMDEF
    cat > /etc/gpm.conf << 'GPMCONF'
# zyvon OS console mouse. /dev/input/mice is built into the zyvon
# kernel (CONFIG_INPUT_MOUSEDEV=y), so PS/2 and USB mice both work.
device=/dev/input/mice
type=exps2
responsiveness=
repeat_type=none
append=''
sample_rate=
GPMCONF
    systemctl enable gpm 2>/dev/null || \
        ln -sf /etc/init.d/gpm /etc/systemd/system/multi-user.target.wants/gpm.service
else
    echo "  [!] gpm not available — console mouse skipped"
fi
systemctl enable zyvon-console-font.service 2>/dev/null || \
    ln -sf /etc/systemd/system/zyvon-console-font.service /etc/systemd/system/multi-user.target.wants/zyvon-console-font.service
# fbcon cursor blink (soft cursor on the framebuffer console); the getty
# wrapper also turns the cursor on per-VT.
cat > /etc/systemd/system/zyvon-cursor.service << 'SVC'
[Unit]
Description=zyvon console cursor blink
After=systemd-vconsole-setup.service
[Service]
Type=oneshot
ExecStart=/bin/sh -c 'echo 1 > /sys/class/graphics/fbcon/cursor_blink 2>/dev/null || true'
[Install]
WantedBy=multi-user.target
SVC
ln -sf /etc/systemd/system/zyvon-cursor.service \
       /etc/systemd/system/multi-user.target.wants/zyvon-cursor.service

# ── Default user: created at build time (not first boot) ──
echo "  [*] Creating default user 'zyvon'..."
# (Its shell and root's are set at the end of this hook, from the edition.)
if ! id zyvon >/dev/null 2>&1; then
    useradd -m -G sudo,netdev,video zyvon
    echo 'zyvon:zyvon' | chpasswd
    cp -r /etc/skel/. /home/zyvon/ 2>/dev/null || true
    chown -R zyvon:zyvon /home/zyvon
fi

# ── The live USB's initramfs: without the driver for NVIDIA cards ──
# live-boot puts nouveau in there with all its firmware, more than everything
# else in it together, and the PC's firmware had to read that from the stick
# before Linux started. Like the drivers for other new cards, it is loaded from
# the system a moment later; until then the picture is the firmware's own.
KMS=/usr/share/initramfs-tools/hooks/kms
[ ! -f $KMS ] || sed -i '/^for module in /s/ nouveau//' $KMS

# ── Optional custom kernel (opt-in via ZYVON_KERNEL_DEB) ──
# Installed last: keep initramfs-tools, install the custom kernel, then drop
# Debian's linux-image so the ISO ships exactly one kernel.
if [ -f /opt/zyvon/vendor/zyvon-kernel.deb ]; then
    echo "  [*] Installing custom zyvon performance kernel..."
    # The kernel release comes from the .deb itself (linux-image-<KREL>):
    # never guess it from a name pattern (the old *-zyvon* glob never matched
    # an older release name, so Debian's kernel stayed and was the one booted).
    ZK_PKG=$(dpkg-deb -f /opt/zyvon/vendor/zyvon-kernel.deb Package 2>/dev/null)
    ZK_REL=${ZK_PKG#linux-image-}
    apt-mark manual initramfs-tools 2>/dev/null || true
    DEBIAN_FRONTEND=noninteractive dpkg -i /opt/zyvon/vendor/zyvon-kernel.deb \
        || DEBIAN_FRONTEND=noninteractive apt-get install -y -f -qq 2>/dev/null || true
    if [ -n "$ZK_REL" ] && [ -f "/boot/vmlinuz-$ZK_REL" ] && [ -d "/lib/modules/$ZK_REL" ]; then
        echo "  [✓] Custom kernel installed: /boot/vmlinuz-$ZK_REL"
        if DEBIAN_FRONTEND=noninteractive dpkg -i /opt/zyvon/vendor/zyvon-headers.deb \
            && [ -e "/lib/modules/$ZK_REL/build/Module.symvers" ]; then
            apt-mark manual "linux-headers-$ZK_REL" >/dev/null 2>&1 || true
            echo "  [✓] Its headers: /usr/src/linux-headers-$ZK_REL"
        else
            echo "  [!] The headers of $ZK_REL did not install"
        fi
        # Drop every other kernel image so the ISO ships (and boots) exactly one.
        OTHER_KERNELS=$(dpkg -l 'linux-image-*' 2>/dev/null | awk '/^ii/{print $2}' | grep -vx "$ZK_PKG" || true)
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq $OTHER_KERNELS 2>/dev/null || true
        apt-get autoremove -y -qq 2>/dev/null || true
        apt-mark manual initramfs-tools 2>/dev/null || true
        update-initramfs -c -k "$ZK_REL" >/dev/null 2>&1 \
            || update-initramfs -u -k "$ZK_REL" >/dev/null 2>&1 || true
        if ls /boot/vmlinuz-* | grep -vqx "/boot/vmlinuz-$ZK_REL"; then
            echo "  [!] another kernel is still present: $(ls /boot/vmlinuz-* | tr '\n' ' ')"
        fi
    else
        echo "  [!] Custom kernel $ZK_REL did not install — keeping Debian's kernel"
    fi
    rm -f /opt/zyvon/vendor/zyvon-kernel.deb /opt/zyvon/vendor/zyvon-headers.deb
fi

# ── Permissions ─────────────────────────────────────────
echo "  [*] Fixing permissions..."
chown -R root:root /opt/zyvon
chmod +x /usr/local/bin/zyvon
[ ! -e /usr/local/bin/locakhost ] || chmod +x /usr/local/bin/locakhost
chmod +x /usr/local/bin/pacman /usr/local/bin/zyvon-term
# Native AUR integration: makepkg shim, apt hooks that keep the libalpm
# databases (local + zyvon-debian sync repo) in sync, the Debian makepkg
# git.sh fix, pacman.conf repo entry — then build both databases now.
/usr/local/bin/pacman --zyvon-selfheal >/dev/null 2>&1 || echo "  [!] pacman selfheal failed"
/usr/local/bin/pacman --zyvon-alpm-repo >/dev/null 2>&1 || true
[ -x /usr/local/bin/makepkg ] && echo "  [✓] AUR integration (makepkg shim, alpm db, zyvon-debian repo)"
chmod +x /usr/local/bin/zyvon-kb
chmod +x /usr/local/bin/zyvon-fast /usr/local/bin/zyvon-norm
chmod +x /opt/zyvon/setup.sh

# ── GRUB menu branding ──────────────────────────────────
# 10_linux appends " GNU/Linux" to any distributor that doesn't already
# end in it. Drop the suffix so installed systems show
# "zyvon OS, with Linux <version>" instead of
# "zyvon OS GNU/Linux, with ..." / Debian's default text.
echo "  [*] Branding GRUB menu entries (10_linux)..."
if [ -f /etc/grub.d/10_linux ]; then
    sed -i 's|OS="${GRUB_DISTRIBUTOR} GNU/Linux"|OS="${GRUB_DISTRIBUTOR}"|' /etc/grub.d/10_linux
    sed -i -E 's|^GRUB_DISTRIBUTOR=.*|GRUB_DISTRIBUTOR="zyvon OS"|' /etc/default/grub 2>/dev/null || \
        echo 'GRUB_DISTRIBUTOR="zyvon OS"' >> /etc/default/grub
fi
echo "✅ Done."
HOOK

# ── Edition-specific chroot config (appended with expansion) ──
cat >> config/hooks/normal/9999-zyvon-customize.hook.chroot << EOF

# The quoted part of this hook cannot see \$DEFAULT_SHELL — set the user/root
# shell here from the expanded value (per edition).
DEFAULT_SHELL="$DEFAULT_SHELL"
grep -qx "\$DEFAULT_SHELL" /etc/shells || echo "\$DEFAULT_SHELL" >> /etc/shells
usermod -s "\$DEFAULT_SHELL" zyvon 2>/dev/null || true
chsh -s "\$DEFAULT_SHELL" root 2>/dev/null || true

# Edition 4 (Fast): fast boot profile — short systemd timeouts.
# zyvon-fast is NOT pre-applied (it purges the tool stack this edition
# ships). Nothing is masked: bluez ships in this edition and only starts on
# demand anyway, so masking would break bluetooth for no boot gain.
if [ "$EDITION" = 4 ]; then
    mkdir -p /etc/systemd/system.conf.d
    cat > /etc/systemd/system.conf.d/10-fastboot.conf << 'FB'
[Manager]
DefaultTimeoutStartSec=5s
DefaultTimeoutStopSec=5s
DefaultRestartSec=100ms
DefaultStartLimitIntervalSec=10s
FB
    echo "[✓] Edition 4 fast boot profile applied"
    # Direct boot, with GRUB behind it. Firmware entries are created on the
    # installed machine's first boot, never here.
    /usr/local/bin/zyvon-boot setup || echo "[!] zyvon-boot setup failed"
fi

# Mistakes in the files of Debian packages (apt runs this later on).
/usr/local/lib/zyvon/package-fixes

# Boot-speed defaults that suit every machine and the live USB too: gpm
# without its 1 s sleep, daily/weekly jobs 15 min after boot (never during
# it), polkit on demand, no ifupdown with nothing to bring up, no per-login
# Bluetooth media proxy, GRUB without a menu. The installed system gets the
# rest (initramfs, fstab, firmware entry) from the installer.
/usr/local/sbin/zyvon-boot-tune image || echo "[!] zyvon-boot-tune image failed"

# Edition 2 (Server): sshd must be on out of the box (the installer also
# offers --ssh, but a server image should be reachable immediately). The
# host-key generator unit is enabled too — its name differs between Debian
# releases (ssh-keygen.service / sshd-keygen.service), enable whichever
# exists, otherwise sshd -t fails with "no hostkeys available" on first boot.
if [ "$EDITION" = 2 ]; then
    systemctl enable --quiet ssh.service 2>/dev/null || true
    for u in ssh-keygen.service sshd-keygen.service; do
        [ -f /usr/lib/systemd/system/\$u ] && systemctl enable --quiet \$u 2>/dev/null || true
    done
    echo "[✓] Edition 2 sshd enabled"
else
    # Editions 1, 3, 4: sshd off (the installer's --ssh turns it on).
    # Debian's postinst enabled it while installing openssh-server. This
    # must be systemctl disable: it keeps deb-systemd-helper's state files,
    # so openssh-server upgrades see the unit as disabled and leave it off
    # (deb-systemd-helper purge would make the next upgrade enable it again).
    for u in ssh.service ssh.socket ssh-keygen.service sshd-keygen.service; do
        [ -f /usr/lib/systemd/system/\$u ] && systemctl disable --quiet \$u 2>/dev/null || true
    done
    echo "[✓] Edition $EDITION: sshd off"
fi

# No SSH host keys in the image: every machine (live or installed) makes its
# own on sshd's first start (ssh.service.d/zyvon-hostkeys.conf). Keys baked
# in here would be shared by every install made from this ISO.
rm -f /etc/ssh/ssh_host_*

# Last step: mark /etc and /var as up to date for this /usr. Without the
# /etc/.updated and /var/.updated stamps, ConditionNeedsUpdate= is true on
# every live boot (the overlay starts empty) and on an install's first boot,
# so ldconfig, the journal catalog rebuild and sysusers run before
# sysinit.target although dpkg's triggers already did that work here. The
# stamps carry /usr's mtime, and the squashfs gives both the same time.
/usr/lib/systemd/systemd-update-done 2>/dev/null || echo "[!] systemd-update-done failed"
EOF
chmod +x config/hooks/normal/9999-zyvon-customize.hook.chroot

# ── Fix GRUB kernel path for non-Debian kernel names ────────
# live-build computes the GRUB kernel path as
#   DEFAULT_KERNEL="$(basename chroot/boot/vmlinuz-*${DEFAULT_FLAVOUR})"
# with flavour "amd64". A custom kernel whose release does not end in
# "-amd64" (e.g. 6.12.115-zyvon) leaves the glob LITERAL, producing
#   linux /live/vmlinuz-*amd64
# in /boot/grub/grub.cfg — GRUB does not expand globs, so UEFI boots fail with
# "file ... not found" / "you need to boot the kernel first". BIOS (isolinux)
# uses the generic /live/vmlinuz and is unaffected.
#
# This binary hook runs AFTER the boot configs are generated (live-build order:
# binary_grub_cfg -> binary_syslinux -> binary_hooks -> binary_iso) and
# rewrites them to the real file names found in the ISO staging tree.
cat > config/hooks/normal/9998-zyvon-bootcfg.binary << 'X'; chmod +x config/hooks/normal/9998-zyvon-bootcfg.binary
#!/bin/sh
# Runs with cwd = <build>/binary (live-build hook convention).
set -e
KIMG=$(ls live/vmlinuz-* 2>/dev/null | head -n1 || true)
IIMG=$(ls live/initrd.img-* 2>/dev/null | head -n1 || true)
[ -n "$KIMG" ] || exit 0
KREL=${KIMG##*/vmlinuz-}
IREL=${IIMG##*/initrd.img-}
[ -n "$KREL" ] || exit 0
for f in boot/grub/grub.cfg boot/grub/loopback.cfg boot/grub/config.cfg \
         isolinux/live.cfg isolinux/isolinux.cfg; do
    [ -f "$f" ] || continue
    sed -i -E \
        -e "s|/live/vmlinuz-[^[:space:]]*|/live/vmlinuz-$KREL|g" \
        -e "s|/live/initrd\.img-[^[:space:]]*|/live/initrd.img-$IREL|g" \
        "$f"
done
echo "  [✓] boot configs point at /live/vmlinuz-$KREL"
X

# ── BUILD ───────────────────────────────────────────────
echo ""
echo "[*] Building ISO (this takes 10-20 minutes)..."
echo ""

lb build 2>&1 | tee "$BUILD_DIR/build.log"

ISO_OUTPUT=$(find . -maxdepth 2 -name '*.iso' -print -quit)
if [ -z "$ISO_OUTPUT" ]; then
    echo "ERROR: lb build made no ISO (see $BUILD_DIR/build.log)." >&2
    exit 1
fi
# The hook only warns when the bundled kernel does not install, and keeps
# Debian's: that image is not the edition, and its payload would hand out
# Debian's kernel files as the new kernel. The release is the one the .deb
# installs (linux-image-<release>), as the hook reads it.
KERNEL_RELEASE=""
if [ "$ZYVON_KERNEL_SHIPPED" = 1 ]; then
    _kpkg=$(dpkg-deb -f "$ZYVON_KERNEL_DEB" Package 2>/dev/null || true)
    KERNEL_RELEASE=${_kpkg#linux-image-}
    if [ -z "$KERNEL_RELEASE" ] || [ ! -f "$BUILD_DIR/chroot/boot/vmlinuz-$KERNEL_RELEASE" ] \
        || [ ! -d "$BUILD_DIR/chroot/lib/modules/$KERNEL_RELEASE" ]; then
        echo "ERROR: the bundled kernel (${_kpkg:-unreadable .deb}) is not in the image; see \"Custom kernel\" in $BUILD_DIR/build.log." >&2
        exit 1
    fi
    if [ ! -e "$BUILD_DIR/chroot/usr/src/linux-headers-$KERNEL_RELEASE/Module.symvers" ]; then
        echo "ERROR: the headers of $KERNEL_RELEASE are not in the image." >&2
        exit 1
    fi
fi

# Copy output
mkdir -p "$OUTPUT_DIR"
cp "$ISO_OUTPUT" "$OUTPUT_DIR/$ISO_NAME.iso"

# ── Update payload ──────────────────────────────────────
# The self-updater (zyvon-update --apply) downloads this SMALL tarball
# instead of the full ~1.2 GB ISO. It contains only the zyvon-owned paths
# (config, /usr/local/bin scripts, makedeb/mist, os-release) plus —
# only when this release ships a kernel — /boot and /lib/modules. This turns
# an 18-minute release update into seconds on normal connections.
UPDATE_NAME="zyvon-update-${VERSION}-amd64.tar.zst"
UPDATE_PATH="$OUTPUT_DIR/$UPDATE_NAME"
UPDATE_SHA=""
UPDATE_SIZE=0
# Payload paths are edition-aware: tar fails on paths that don't exist in
# the chroot (edition 2 has no locakhost: it ships without python3).
UPDATE_PATHS="opt/zyvon etc/zyvon/autostart.d etc/zyvon/bashrc etc/systemd/system/ssh.service.d \
  etc/sysctl.d/90-zyvon.conf etc/systemd/network/05-zyvon-virtual.network \
  etc/systemd/zram-generator.conf etc/systemd/system/earlyoom.service.d etc/tmpfiles.d/zyvon-memory.conf \
  etc/modprobe.d/zyvon-pcspkr.conf etc/sysctl.d/50-bubblewrap.conf \
  etc/systemd/system/bluetooth.service.d/zyvon.conf etc/systemd/system-generators/systemd-ssh-generator \
  etc/sudoers.d/zyvon-tty etc/profile.d/zyvon-ssh-agent.sh etc/ssh/ssh_config.d/zyvon.conf \
  etc/systemd/system/serial-getty@.service.d/zyvon-present.conf \
  usr/share/consolefonts/zyvon16.psf.gz \
  usr/share/consolefonts/zyvon24.psf.gz \
  usr/share/consolefonts/zyvon32.psf.gz usr/local/bin/zyvon-console-font usr/local/bin/zyvon-mouse \
  etc/systemd/system/zyvon-mouse-setup.service etc/systemd/system/multi-user.target.wants/zyvon-mouse-setup.service \
  etc/systemd/system/zyvon-console-font.service \
  etc/systemd/system/multi-user.target.wants/zyvon-console-font.service \
  etc/profile.d/zyvon-version.sh etc/profile.d/zyvon-path.sh etc/profile.d/zyvon-locale.sh etc/os-release \
  etc/zyvon/zyvon-os-release etc/apt/apt.conf.d/99zyvon-os-release \
  etc/issue etc/motd \
  usr/local/bin/pacman usr/local/bin/zyvon-session usr/local/bin/zyvon usr/local/bin/zyvon-term \
  usr/local/bin/zyvon-kb usr/local/bin/zyvon-fast usr/local/bin/zyvon-norm \
  usr/local/bin/zyvon-install usr/local/bin/zyvon-update usr/local/bin/zyvon-getty \
  usr/local/bin/zyvon-v usr/local/bin/zyvon-os-release-restore \
  usr/lib/systemd/system/zyvon-os-release.service \
  etc/systemd/system/multi-user.target.wants/zyvon-os-release.service \
  usr/local/bin/mist usr/local/bin/pkx \
  usr/share/makedeb/makedeb-rs \
  usr/local/sbin/zyvon-migrate etc/systemd/system/zyvon-migrate.service \
  etc/systemd/system/multi-user.target.wants/zyvon-migrate.service \
  usr/local/sbin/zyvon-boot-tune etc/systemd/system/zyvon-boot-tune.service \
  etc/systemd/system/zyvon-boot-tune.timer etc/systemd/system/timers.target.wants/zyvon-boot-tune.timer \
  etc/systemd/system.conf.d/zyvon-boot.conf \
  usr/local/bin/zyvon-qr usr/local/bin/zyvon-recovery usr/local/lib/zyvon/repair usr/local/lib/zyvon/initramfs \
  usr/local/lib/zyvon/package-fixes \
  etc/systemd/system/zyvon-bootscreen.service etc/systemd/system/zyvon-bootscreen-end.service \
  etc/systemd/system/zyvon-recovery.service \
  etc/systemd/system/sysinit.target.wants/zyvon-bootscreen.service \
  etc/systemd/system/multi-user.target.wants/zyvon-bootscreen-end.service \
  etc/systemd/system/emergency.service.d/zyvon-screen.conf etc/systemd/system/rescue.service.d/zyvon-screen.conf \
  etc/systemd/system/plymouth-start.service.d/zyvon-screen.conf \
  etc/systemd/system/getty@tty1.service.d/zyvon-screen.conf etc/systemd/system/duxdm.service.d/zyvon-screen.conf \
  etc/tmpfiles.d/10-zyvon-resolv.conf \
  usr/local/bin/zyvon-driver usr/local/bin/prime-run usr/local/bin/zyvon-wifi etc/systemd/system/zyvon-driver.service \
  etc/systemd/system/NetworkManager.service.d/zyvon-wifi.conf etc/dkms/framework.conf.d/zyvon.conf \
  etc/X11/Xsession.d/38zyvon-refresh \
  etc/systemd/system/multi-user.target.wants/zyvon-driver.service \
  usr/share/zyvon usr/share/pixmaps/zyvon.svg usr/share/icons/hicolor/scalable/apps/zyvon.svg \
  usr/local/bin/zyvon-fetch usr/local/bin/zyvon-tips usr/local/bin/zyvon-logo etc/zyvon/tips etc/zyvon/foot.ini \
  etc/fastfetch etc/xdg/fastfetch etc/skel \
  etc/lsb-release etc/issue.net etc/dpkg/origins/zyvon etc/dpkg/origins/default"
# AUR integration files: shipped when present (the wrapper also recreates
# them on its first root run, so an older payload never leaves them stale).
for _opt in usr/local/bin/makepkg etc/apt/apt.conf.d/99zyvon-alpm usr/share/makepkg/source/git.sh; do
    [ -e "$BUILD_DIR/chroot/$_opt" ] && UPDATE_PATHS="$UPDATE_PATHS $_opt"
done
case "$EDITION" in
    1|3)
        UPDATE_PATHS="$UPDATE_PATHS usr/local/bin/locakhost"
        ;;
    4)
        UPDATE_PATHS="$UPDATE_PATHS usr/local/bin/locakhost etc/fish \
          usr/local/bin/zyvon-boot \
          etc/systemd/system/zyvon-boot-sync.service etc/grub.d/01_zyvon \
          etc/kernel/postinst.d/zz-zyvon-boot etc/initramfs/post-update.d/zz-zyvon-boot"
        ;;
esac
# A bundled kernel always ships in the payload. Updaters apply only the
# newest payload (no catch-up through skipped releases), so leaving the
# kernel out when it is "unchanged since the last release" stranded every
# machine that skipped the release which brought it: e.g. 1.40.0 -> 1.41.1
# would keep the old promptli kernel forever. ~230 MB more per update.
# (KERNEL_RELEASE was checked right after lb build.)
KERNEL_IN_PAYLOAD="$ZYVON_KERNEL_SHIPPED"
if [ "$KERNEL_IN_PAYLOAD" = 1 ]; then
    UPDATE_PATHS="$UPDATE_PATHS boot lib/modules usr/src/linux-headers-$KERNEL_RELEASE"
fi
# One-shot GRUB rebrand hook, shipped ONLY in the update payload.
# Existing machines run an older zyvon-update binary that only
# regenerates grub.cfg when the kernel changes — but it ALWAYS rebuilds
# the initramfs, and mkinitramfs executes /etc/initramfs-tools/hooks/*.
# This hook therefore rebrands the installed GRUB menu on the FIRST
# 1.33.3 update and removes itself. Written into the chroot just for the
# payload tar below (the live ISO is already built and stays clean).
mkdir -p "$BUILD_DIR/chroot/etc/initramfs-tools/hooks"
cat > "$BUILD_DIR/chroot/etc/initramfs-tools/hooks/zz-grub-rebrand" << 'X'
#!/bin/sh
# One-shot: set GRUB_DISTRIBUTOR=zyvon OS, drop the " GNU/Linux"
# suffix 10_linux appends, regenerate grub.cfg, then remove this hook.
GRUBF=/etc/default/grub
if grep -q '^GRUB_DISTRIBUTOR=' "$GRUBF" 2>/dev/null; then
    sed -i -E 's|^GRUB_DISTRIBUTOR=.*|GRUB_DISTRIBUTOR="zyvon OS"|' "$GRUBF"
else
    echo 'GRUB_DISTRIBUTOR="zyvon OS"' >> "$GRUBF"
fi
if [ -f /etc/grub.d/10_linux ]; then
    sed -i 's|OS="${GRUB_DISTRIBUTOR} GNU/Linux"|OS="${GRUB_DISTRIBUTOR}"|' /etc/grub.d/10_linux
fi
update-grub >/dev/null 2>&1 || true
rm -f /etc/initramfs-tools/hooks/zz-grub-rebrand
exit 0
X
chmod +x "$BUILD_DIR/chroot/etc/initramfs-tools/hooks/zz-grub-rebrand"
UPDATE_PATHS="$UPDATE_PATHS etc/initramfs-tools/hooks/zz-grub-rebrand"
if [ -d "$BUILD_DIR/chroot" ]; then
    echo "[*] Building update payload $UPDATE_NAME ..."
    # shellcheck disable=SC2086
    # Never the image's initramfs: it is the live USB's (live-boot, every
    # driver, 110 MB). The updater builds one for a new kernel, and
    # zyvon-boot-tune keeps it small; an unpacked image initrd would
    # replace the small one with the big one again.
    tar --zstd -cf "$UPDATE_PATH" --exclude='boot/initrd.img-*' -C "$BUILD_DIR/chroot" $UPDATE_PATHS
    UPDATE_SHA=$(sha256sum "$UPDATE_PATH" | cut -d' ' -f1)
    UPDATE_SIZE=$(stat -c %s "$UPDATE_PATH")
    echo "[✓] Update payload: $(du -h "$UPDATE_PATH" | cut -f1)"
else
    echo "[!] chroot missing — update payload skipped (updaters will fall back to the ISO)"
fi

# (Re)generate the release manifest so the website /api/os/latest always
# matches the freshly built ISO + update payload (sha256 + size recomputed).
ISO_PATH="$OUTPUT_DIR/$ISO_NAME.iso"
if [ -f "$ISO_PATH" ]; then
    # What this image really ships (KERNEL_RELEASE is set only when the
    # zyvon kernel made it into the image), not what the edition usually has.
    if [ -n "$KERNEL_RELEASE" ]; then
        KERNEL_NOTE="Kernel $KERNEL_RELEASE (zyvon build, -march=x86-64 baseline): runs on every 64-bit x86 CPU"
    else
        KERNEL_NOTE="Debian 13 stable kernel (linux-image-amd64) with the full driver set"
    fi
    ISO_SHA=$(sha256sum "$ISO_PATH" | cut -d' ' -f1)
    ISO_SIZE=$(stat -c %s "$ISO_PATH")
    ISO_DATE=$(date -u +%Y-%m-%d)
    # What is new in this release, one per line, before the standing notes.
    RELEASE_NOTES_NEW=$(sed -e '/^[[:space:]]*$/d' -e 's/[\\"]/\\&/g' -e 's/.*/    "&",/' \
        "$SCRIPT_DIR_REPO/tools/release-notes.txt" 2>/dev/null || true)
    cat > "$OUTPUT_DIR/latest.json" << JSON
{
  "name": "zyvon OS",
  "version": "${VERSION}",
  "codename": "L1-433",
  "base": "Debian 13 (trixie)",
  "arch": "amd64",
  "iso_filename": "$ISO_NAME.iso",
  "iso_url": "/api/os/iso",
  "sha256": "$ISO_SHA",
  "size_bytes": $ISO_SIZE,
  "update_filename": "$UPDATE_NAME",
  "update_url": "/api/os/update",
  "update_sha256": "$UPDATE_SHA",
  "update_size_bytes": $UPDATE_SIZE,
  "includes_kernel": $KERNEL_IN_PAYLOAD,
  "kernel_release": "$KERNEL_RELEASE",
  "released_at": "$ISO_DATE",
  "edition": ${EDITION},
  "edition_name": "${EDITION_NAME}",
  "release_notes": [
$RELEASE_NOTES_NEW
    "NATIVE AUR: pacman -S <pkg> resolves the whole AUR dependency tree (AUR RPC + .SRCINFO, split packages, provides), builds every AUR dependency first, and installs each result as a real .deb",
    "Arch dependencies map to Debian packages automatically — runtime libraries AND the -dev headers needed to compile (gtk3, openssl, python-*, perl-*, sonames, …), plus Arch's implicit base-devel toolchain",
    "Converted packages carry real Depends (dpkg-shlibdeps), Provides/Conflicts/Replaces, valid Debian names/versions, conffiles, and maintainer scripts that run the Arch install functions and pacman hook equivalents (sysusers, tmpfiles, systemd, icon/mime/desktop caches)",
    "yay, paru and makepkg -si work unmodified: a libalpm local database mirrors dpkg, a zyvon-debian sync repo exposes every Debian package to AUR helpers, and a makepkg shim installs build headers",
    "AUR upgrades for real: pacman -Syu / pkx -Syu compare installed vs AUR versions and rebuild only outdated packages (pacman -Sua, -Qua; --devel for -git packages)",
    "Fixed Debian 13's makepkg git source bug (git clone ---mirror) — every -git AUR package failed before",
    "Go and Rust AUR packages build: Go fetches the toolchain a module needs, Rust uses rustup when no toolchain is installed; Python packages install where Debian's python3 finds them",
    "pacman -Ss / -Si search and show Debian AND the AUR; pkx routes Arch names (python-foo, gtk3, …) through the same resolver",
    "Four editions: 1.x Fun (bash + beta kernel), 2.x Server (bash + sshd), 3.x Stable, 4.x Fast (fish + fast boot) — each built from its own git branch",
    "pkx is FORCED on every system: every update payload ships it and the updater verifies it exists after applying",
    "os-release branding guard: an apt hook + boot service keep the zyvon identity after Debian base-files upgrades",
    "FAST UPDATES: pkx -Syu downloads a small update payload (tar.zst) instead of the full ISO; on the editions with the zyvon kernel, the kernel always comes with it",
    "$KERNEL_NOTE",
    "Minimal, bloat-free base — no window manager, no desktop environment; Rust TUI installer (zyvon-install)",
    "EFI installs boot on any firmware, even with empty NVRAM (removable GRUB fallback)"
  ],
  "default_credentials": {
    "user": "zyvon",
    "password": "zyvon"
  }
}
JSON
    echo "[✓] Regenerated $OUTPUT_DIR/latest.json (sha256 $ISO_SHA)"
    # Stable per-edition manifest name (latest-2.json, …) — the website
    # serves /api/os/latest?edition=N from it, and installed machines
    # request their own edition so releases never cross editions.
    if [ "$EDITION" != 1 ]; then
        cp "$OUTPUT_DIR/latest.json" "$OUTPUT_DIR/latest-${EDITION}.json"
        cp "$OUTPUT_DIR/latest.json" "$OUTPUT_DIR/latest-${VERSION}.json"
        # Only edition 1 owns the default latest.json (the site's /api/os/latest
        # and the download page). Publishing a 2.x+ manifest there would make
        # edition-1 machines (and the website) see a foreign edition.
        rm -f "$OUTPUT_DIR/latest.json"
    fi
fi

# The web server (running as the invoking user, not root) must be able to
# write enrollments.jsonl + latest.json into this directory.
# Everything in it is this build's (it was wiped at the start), and the
# manifests are latest-N.json / latest-VERSION.json on editions 2-4.
OUT_OWNER="${SUDO_USER:-$(logname 2>/dev/null || echo root)}"
chown "$OUT_OWNER":"$(id -gn "$OUT_OWNER" 2>/dev/null || echo root)" "$OUTPUT_DIR" "$OUTPUT_DIR"/* 2>/dev/null || true

echo ""
echo "================================================"
echo "  ✅ zyvon OS built successfully!"
echo "  📀 $OUTPUT_DIR/$ISO_NAME.iso"
echo "  📏 $(du -h "$OUTPUT_DIR/$ISO_NAME.iso" | cut -f1)"
echo "================================================"
