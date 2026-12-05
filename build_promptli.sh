#!/bin/bash
# ================================================================
#  zyvun OS — Native x86_64 Builder
#  Run this on a Debian/Ubuntu x86_64 machine.
#  All QEMU workarounds removed since we are native.
# ================================================================
set -euo pipefail

# Versioning: major is set by hand and is the EDITION — 1 = fun (zsh, beta
# kernels), 2 = server (dash, sshd, nothing else), 3 = stable user (stable
# kernel, all drivers), 4 = tiktok (fish, fast boot). Minor counts
# features/big changes; patch counts every bug fix, however small.
VERSION="${VERSION:-1.34.0}"
EDITION="${VERSION%%.*}"
case "$EDITION" in
    2) EDITION_NAME="Server" ;;
    3) EDITION_NAME="Stable" ;;
    4) EDITION_NAME="Fast" ;;
    *) EDITION_NAME="Fun" ;;
esac
# Default interactive shell per edition (2 wants the lightest reliable
# shell, 4 wants fish; 1/3 keep the zsh setup).
case "$EDITION" in
    2) DEFAULT_SHELL=/bin/dash ;;
    4) DEFAULT_SHELL=/usr/bin/fish ;;
    *) DEFAULT_SHELL=/usr/bin/zsh ;;
esac
ISO_NAME="zyvun-os-${VERSION}-amd64"
# Set to 1 when PROMPTLI_KERNEL_DEB bundles a custom kernel — the update
# payload then also ships /boot + /lib/modules so pacman -Syu upgrades it.
PROMPTLI_KERNEL_SHIPPED=0

echo "================================================"
echo "  zyvun OS — Native x86_64 ISO Builder"
echo "================================================"
echo ""
echo "This script will:"
echo "  1. Install build dependencies (live-build etc.)"
echo "  2. Build a custom, minimal Debian live ISO (edition ${EDITION}: ${EDITION_NAME}; no WM/DE):"
echo "     - locakHost web server (terminal: just type 'locakhost')"
echo "     - Rust TUI installer (zyvun-install); updates via pkx update / pacman -Syu"
echo "     - pkx: one package installer for apt + AUR (ships in every edition)"
echo "  3. Output: zyvun-os-${VERSION}-amd64.iso"
echo ""

# NOTE: /tmp on this host is a tmpfs mounted with 'nodev', which breaks
# device-node creation inside the chroot (debootstrap/dpkg need /dev/null,
# /dev/pts, etc.). Build under a real filesystem (/ is ext4) instead.
BUILD_DIR="/var/tmp/zyvun-build-${VERSION}"
OUTPUT_DIR="${PROMPTLI_OUTPUT_DIR:-$HOME/zyvun-os-output}"

# Safety: the script does `rm -rf "$OUTPUT_DIR"` at start. Refuse to run
# when OUTPUT_DIR points at the directory the live website serves (its
# latest.json + ISOs would be wiped mid-serve). Builds stage elsewhere and
# are copied in by hand when they pass.
case "$OUTPUT_DIR" in
    */PromptLi_os/output|*/PromptLi_os/output/)
        echo "ERROR: OUTPUT_DIR=$OUTPUT_DIR is the live-served directory." >&2
        echo "       The build wipes its output dir — use a staging dir" >&2
        echo "       (e.g. PROMPTLI_OUTPUT_DIR=/var/tmp/outputXXXX)." >&2
        exit 1
        ;;
esac

# Absolute path of this repo — captured BEFORE any `cd` so the build can
# find sibling sources (the Rust installer binary) from anywhere.
SCRIPT_DIR_REPO="$(cd "$(dirname "$0")" && pwd)"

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
rm -rf "$BUILD_DIR" "$OUTPUT_DIR"
mkdir -p "$BUILD_DIR" "$OUTPUT_DIR"
cd "$BUILD_DIR"

echo "[*] Configuring live-build..."

# Configure
lb config noauto \
    --architecture amd64 \
    --distribution trixie \
    --archive-areas "main contrib non-free non-free-firmware" \
    --bootappend-live "boot=live quiet" \
    --debian-installer none \
    --iso-application "zyvun OS" \
    --iso-publisher "zyvun" \
    --iso-volume "zyvun OS ${VERSION}" \
    --linux-flavours amd64 \
    --memtest none \
    --binary-images iso-hybrid

# ── Bootloader: no menu, zyvun branding ───────────────
# Override the live-build templates so the ISO boots straight into
# zyvun OS with zero delay — no "Debian GNU/Linux … Live system /
# fail-safe / Utilities" menu on either BIOS (isolinux) or UEFI (GRUB).
echo "[*] Customizing bootloader (no menu, zyvun branding)..."
mkdir -p config/bootloaders/isolinux config/bootloaders/syslinux_common config/bootloaders/grub-pc

cat > config/bootloaders/isolinux/isolinux.cfg << 'X'
default live
prompt 0
timeout 0

include live.cfg
X

cat > config/bootloaders/syslinux_common/live.cfg.in << X
label live
	menu label ^zyvun OS ${VERSION}
	menu default
	linux @LINUX@
	initrd @INITRD@
	append @APPEND_LIVE@

label live-failsafe
	menu label zyvun OS ${VERSION} (fail-safe mode)
	linux @LINUX@
	initrd @INITRD@
	append @APPEND_LIVE_FAILSAFE@
X

cat > config/bootloaders/grub-pc/grub.cfg << X
set default=0
set timeout=0

menuentry "zyvun OS ${VERSION}" {
	linux	@KERNEL_LIVE@ @APPEND_LIVE@
	initrd	@INITRD_LIVE@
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
# thing zyvun never ships without), networking basics, and sshd (a
# server-first distro must be reachable).
PKG_BASE="linux-image-amd64 live-boot live-tools
systemd-sysv systemd-resolved systemd-timesyncd sudo adduser openssh-server
initramfs-tools busybox kmod e2fsprogs pciutils usbutils kbd console-setup
iproute2 curl wget git ca-certificates less rsync vim htop unzip
parted fdisk util-linux dosfstools squashfs-tools gdisk cryptsetup
grub-pc-bin grub-efi-amd64 grub-efi-amd64-bin efibootmgr os-prober
pacman-package-manager gnupg
build-essential binutils fakeroot file gettext gawk libarchive-tools lsb-release zstd
libssl-dev pkgconf libalpm-dev libarchive-dev libcurl4-openssl-dev libgpgme-dev
rustup intel-microcode amd64-microcode firmware-linux-free"

case "$EDITION" in
    2)
        # Server: the lightest reliable shell (dash), sshd, server
        # essentials only. NO zsh, NO fastfetch/fzf/ripgrep stack, NO
        # python, NO gpm, NO wifi/audio/bluetooth drivers or firmware.
        PKG_EXTRA=""
        ;;
    4)
        # Fast: fish + the fun tools, lean drivers (keep firmware + wifi
        # minimal), zyvun-fast pre-applied for a 2-second boot.
        PKG_EXTRA="fish fastfetch fzf eza bat ripgrep fd-find zoxide btop tmux
p7zip-full
wpasupplicant iw wireless-tools
bluez pipewire pipewire-pulse wireplumber alsa-utils
firmware-linux firmware-misc-nonfree firmware-iwlwifi firmware-realtek
firmware-ath9k-htc firmware-brcm80211 firmware-intel-sound firmware-sof-signed"
        ;;
    *)
        # 1 (fun) and 3 (stable user): zsh + the modern tool stack + the
        # full driver groups + firmware; 3 also adds tablet helpers.
        PKG_EXTRA="zsh zsh-autosuggestions zsh-syntax-highlighting zsh-common
fastfetch fzf eza bat ripgrep fd-find zoxide btop tmux gpm p7zip-full
wpasupplicant iw wireless-tools
bluez pipewire pipewire-pulse wireplumber alsa-utils
firmware-linux firmware-misc-nonfree firmware-iwlwifi firmware-realtek
firmware-ath9k-htc firmware-brcm80211 firmware-intel-sound firmware-sof-signed
python3 python3-pip python3-venv"
        if [ "$EDITION" = 3 ]; then
            PKG_EXTRA="$PKG_EXTRA libwacom9"
        fi
        ;;
esac

{
    echo "# zyvun OS ${VERSION} (${EDITION_NAME} edition) — no WM, no DE, no Xorg."
    echo "$PKG_BASE"
    echo "$PKG_EXTRA"
} > config/package-lists/zyvun.list.chroot

# ── Create project files ─────────────────────────────────
echo "[*] Creating zyvun project files..."

PROJECT_DIR="$BUILD_DIR/zyvun-project"
mkdir -p "$PROJECT_DIR"/tools

# No GUI assistant: zyvun OS is terminal-first and minimal.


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

# /opt/zyvun (no GUI assets — zyvun OS has no desktop environment)
if [ "$EDITION" != 2 ]; then
    # locakhost needs python3, which the Server edition deliberately
    # ships without — skip it there.
    mkdir -p "$INCLUDES/opt/zyvun"/tools
    cp "$PROJECT_DIR/tools/locakhost.py" "$INCLUDES/opt/zyvun/tools/"
fi

# CLI wrappers: type 'zyvun' or 'locakhost' in terminal
mkdir -p "$INCLUDES/usr/local/bin"
cat > "$INCLUDES/usr/local/bin/zyvun" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvun"
#!/bin/sh
# Quick pointer to the zyvun tooling.
echo "zyvun OS — packages: pkx install <pkg> (apt + AUR); updates: pkx update (or pacman -Syu)"
X
if [ "$EDITION" != 2 ]; then
cat > "$INCLUDES/usr/local/bin/locakhost" << 'X'; chmod +x "$INCLUDES/usr/local/bin/locakhost"
#!/bin/sh
exec python3 /opt/zyvun/tools/locakhost.py "$@"
X
fi

# ── zyvun-fast / zyvun-norm: bloat mode switch ──────
# FAST mode strips almost everything non-essential (python tools, zsh,
# fbterm, docs, extra packages) but ALWAYS keeps AUR support (pacman/makedeb/
# mist), the installer/updater, and networking. zsh is replaced with bash;
# systemd stays as PID1 (removing it wholesale would break login/network),
# but its optional timers/services are masked for a faster, lighter boot.
# NORM mode restores everything — packages from the internet, tools
# from the live ISO or a fresh ISO download from the website.
cat > "$INCLUDES/usr/local/bin/zyvun-fast" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvun-fast"
#!/bin/sh
# zyvun OS — FAST mode: remove almost everything non-essential.
# Keeps: kernel, bootloader, pacman/AUR (makedeb, mist), installer/updater,
# networking, fastfetch. Replaces zsh with bash.
set -eu
[ "$(id -u)" = 0 ] || exec sudo -E "$0" "$@"

if [ -e /etc/zyvun/fast ]; then
    echo "Already in FAST mode. Restore with: zyvun-norm"
    exit 0
fi

echo "zyvun OS → FAST mode (removing zsh, python tools, docs ...)"

# AUR support + installer must never be removed by the purge/autoremove.
# (pkx lives in /usr/local/bin — a plain file, never touched by apt purge.)
apt-mark manual pacman-package-manager makedeb makedeb-beta mist build-essential gnupg \
    fakeroot file gettext gawk libarchive-tools lsb-release zstd \
    squashfs-tools rsync curl 2>/dev/null || true

# 1. Purge heavy/optional packages.
apt-get purge -y -qq \
    zsh zsh-common zsh-autosuggestions zsh-syntax-highlighting \
    fzf eza bat ripgrep fd-find zoxide btop tmux \
    fonts-dejavu-core fonts-dejavu-mono \
    python3 python3-minimal python3-pip python3-venv python3-yaml python3-requests \
    man-db manpages unzip p7zip-full htop 2>/dev/null || true
apt-get autoremove -y --purge -qq 2>/dev/null || true
apt-get clean -qq 2>/dev/null || true

# 2. Remove the AI assistant + python-based extras.
rm -rf /opt/zyvun/tools /opt/zyvun/zyvun-wallpaper.py
rm -rf /usr/share/oh-my-zsh /usr/local/bin/starship
rm -f /usr/local/bin/zyvun /usr/local/bin/locakhost /usr/local/bin/zyvun-term
rm -f /etc/skel/.fbtermrc /root/.fbtermrc 2>/dev/null

# 3. zsh → bash. Use usermod (NOT chsh): once zsh is purged it vanishes
#    from /etc/shells while root's shell is still zsh, which makes PAM's
#    pam_shells reject chsh with "Authentication failure". usermod edits
#    /etc/passwd directly and never touches PAM.
usermod -s /bin/bash zyvun 2>/dev/null || true
usermod -s /bin/bash root 2>/dev/null || true
sed -i 's|^SHELL=.*|SHELL=/bin/bash|' /etc/default/useradd 2>/dev/null || true

# 4. Mask optional systemd units (faster boot, less idle RAM).
# NOTE: wpa_supplicant.service is NOT masked here — wifi drivers can be
# selected at install time and must keep working in FAST mode.
for unit in apt-daily.timer apt-daily-upgrade.timer man-db.timer \
            systemd-tmpfiles-clean.timer e2scrub_all.timer e2scrub_reap.service \
            fstrim.timer ModemManager.service; do
    ln -sf /dev/null "/etc/systemd/system/$unit"
done
# Wifi selected at install time → undo the base image's wpa mask.
if dpkg -s wpasupplicant >/dev/null 2>&1; then
    rm -f /etc/systemd/system/wpa_supplicant.service
fi
# One getty only (tty1), no fbterm — plain console login.
mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=6\n' > /etc/systemd/logind.conf.d/zyvun.conf
rm -rf /etc/systemd/system/getty@tty1.service.d
# Tighter journald caps.
mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nRuntimeMaxUse=4M\nRuntimeMaxFileSize=2M\nSystemMaxUse=16M\n' > /etc/systemd/journald.conf.d/zyvun.conf

# 5. Record the mode so fastfetch shows it (via os-release PRETTY_NAME).
# Idempotent, and repairs any previously-broken (duplicated) suffix state.
for KEY in PRETTY_NAME VERSION; do
    BASE=$(sed -n -E "s/^${KEY}=\"([^\"]*)\".*/\\1/p" /etc/os-release)
    BASE=${BASE%% fast}; BASE=${BASE%% norm}
    sed -i -E "s|^${KEY}=.*$|${KEY}=\"${BASE} fast\"|" /etc/os-release
done
touch /etc/zyvun/fast
rm -f /etc/zyvun/norm

echo ""
echo "✅ FAST mode active — zsh, python tools, docs removed;"
echo "   pacman/AUR kept; systemd services masked; one plain getty."
echo "   Reboot for full effect. Restore with: zyvun-norm"
X

cat > "$INCLUDES/usr/local/bin/zyvun-norm" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvun-norm"
#!/bin/sh
# zyvun OS — NORM mode: restore everything zyvun-fast removed.
# Packages come from the internet (apt); tools come from the live
# ISO when booted from it, otherwise a fresh ISO is downloaded from the
# website.
set -eu
[ "$(id -u)" = 0 ] || exec sudo -E "$0" "$@"

if [ ! -e /etc/zyvun/fast ]; then
    echo "Already in NORM mode."
    exit 0
fi

echo "zyvun OS → NORM mode (restoring zsh, tools ...)"

# 1. Reinstall packages from the internet.
apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    zsh zsh-common zsh-autosuggestions zsh-syntax-highlighting \
    fzf eza bat ripgrep fd-find zoxide btop tmux \
    fonts-dejavu-core fonts-dejavu-mono \
    python3 python3-pip python3-venv python3-yaml python3-requests \
    man-db manpages unzip p7zip-full htop 2>/dev/null || true

# 2. Restore tools: live ISO first, else download the ISO.
SQS=""
[ -f /run/live/medium/live/filesystem.squashfs ] && SQS=/run/live/medium/live/filesystem.squashfs
if [ -z "$SQS" ]; then
    ISO=/var/tmp/zyvun-restore.iso
    MNT=/var/tmp/pl-iso-mnt
    echo "Downloading zyvun OS ISO to restore tools ..."
    curl -fL --retry 2 -o "$ISO" "https://webnotes.work/api/os/iso" \
        || wget -O "$ISO" "https://webnotes.work/api/os/iso" || true
    if [ -s "$ISO" ]; then
        mkdir -p "$MNT"
        mount -o loop,ro "$ISO" "$MNT" 2>/dev/null || true
        [ -f "$MNT/live/filesystem.squashfs" ] && SQS="$MNT/live/filesystem.squashfs"
    fi
fi
if [ -n "$SQS" ]; then
    unsquashfs -f -no-progress -d / "$SQS" \
        opt/zyvun/tools \
        usr/local/bin/locakhost usr/local/bin/zyvun \
        usr/local/bin/zyvun-term usr/local/bin/zyvun-kb \
        usr/local/bin/starship usr/share/oh-my-zsh 2>/dev/null || true
    chmod +x /usr/local/bin/locakhost \
        /usr/local/bin/zyvun /usr/local/bin/zyvun-term \
        /usr/local/bin/zyvun-kb /usr/local/bin/starship 2>/dev/null || true
fi
umount /var/tmp/pl-iso-mnt 2>/dev/null || true
rm -rf /var/tmp/pl-iso-mnt /var/tmp/zyvun-restore.iso

# 3. bash → zsh (usermod, same PAM-proof approach as zyvun-fast).
usermod -s /usr/bin/zsh zyvun 2>/dev/null || true
usermod -s /usr/bin/zsh root 2>/dev/null || true
sed -i 's|^SHELL=.*|SHELL=/usr/bin/zsh|' /etc/default/useradd 2>/dev/null || true

# 4. Re-enable the units FAST masked (apt timers come back; the build's own
#    masks — ModemManager, wpa_supplicant, cron, fstrim, e2scrub — stay).
for unit in apt-daily.timer apt-daily-upgrade.timer; do
    rm -f "/etc/systemd/system/$unit"
done
# Re-apply the build's default mask set so a man-db/etc. reinstall cannot
# enable timers that zyvun keeps masked (also silences the
# deb-systemd-helper "preset failed" noise during the installs above).
for unit in systemd-networkd-wait-online.service NetworkManager-wait-online.service \
            ModemManager.service man-db.timer fstrim.timer cron.service \
            wpa_supplicant.service e2scrub_all.timer e2scrub_reap.service \
            systemd-tmpfiles-clean.timer; do
    ln -sf /dev/null "/etc/systemd/system/$unit"
done
# Wifi selected at install time → undo the base image's wpa mask.
if dpkg -s wpasupplicant >/dev/null 2>&1; then
    rm -f /etc/systemd/system/wpa_supplicant.service
fi
mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=6\n' > /etc/systemd/logind.conf.d/zyvun.conf
mkdir -p /etc/systemd/system/getty@tty1.service.d
cat > /etc/systemd/system/getty@tty1.service.d/zyvun-getty.conf << 'DROP'
[Service]
ExecStart=
ExecStart=-/usr/local/bin/zyvun-getty %I
DROP
mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nRuntimeMaxUse=16M\nRuntimeMaxFileSize=8M\nSystemMaxUse=64M\n' > /etc/systemd/journald.conf.d/zyvun.conf

# 5. Mode marker + os-release (idempotent; repairs broken suffixes).
rm -f /etc/zyvun/fast
touch /etc/zyvun/norm
for KEY in PRETTY_NAME VERSION; do
    BASE=$(sed -n -E "s/^${KEY}=\"([^\"]*)\".*/\\1/p" /etc/os-release)
    BASE=${BASE%% fast}; BASE=${BASE%% norm}
    sed -i -E "s|^${KEY}=.*$|${KEY}=\"${BASE} norm\"|" /etc/os-release
done

echo ""
echo "✅ NORM mode restored — zsh, tools back; apt timers re-enabled."
echo "   fastfetch now shows '(norm)'. Reboot for full effect."
X

# pacman: translation wrapper — Debian packages via apt, AUR packages built
# with makedeb. /usr/local/bin wins over /usr/bin/pacman on PATH.
cat > "$INCLUDES/usr/local/bin/pacman" << 'X'; chmod +x "$INCLUDES/usr/local/bin/pacman"
#!/bin/sh
# pacman wrapper for zyvun OS (Debian-based).
#   -S pkg   install: Debian package if it exists, otherwise build from AUR
#   -Syu     apt update + upgrade
#   -Ss q    search Debian repos
#   -Q       list installed packages
#   -R pkg   remove a package
set -e

# Debian package name(s) for a common Arch dependency (echoes nothing when
# the raw name already exists in Debian or no mapping is known).
map_aur_dep() {
    case "$1" in
        go)      echo "golang-go" ;;
        python)  echo "python3" ;;
        pip)     echo "python3-pip" ;;
        ninja)   echo "ninja-build" ;;
        rust)    echo "rustc cargo" ;;
        rustup)  echo "rustup" ;;
        glibc)   echo "libc6-dev" ;;
        zlib)    echo "zlib1g-dev" ;;
        xz)      echo "xz-utils" ;;
        libgl)   echo "libgl1" ;;
        libx11)  echo "libx11-6" ;;
        libxext) echo "libxext6" ;;
        expat)   echo "libexpat1" ;;
        openssl) echo "openssl" ;;
        *)       echo "" ;;
    esac
}

# Record a package as AUR-installed (foreign to apt) so `pacman -Qm`
# (yay's "foreign packages" query) can answer honestly.
record_aur_pkg() {
    mkdir -p /var/lib/zyvun
    grep -qx "$1" /var/lib/zyvun/aur-pkgs 2>/dev/null || echo "$1" >> /var/lib/zyvun/aur-pkgs
    mkdir -p /var/lib/promptli
    grep -qx "$1" /var/lib/promptli/aur-pkgs 2>/dev/null || echo "$1" >> /var/lib/promptli/aur-pkgs
}

# Rewrite a .deb's control so an Arch architecture label matches Debian.
# Some AUR toolchains produce `Architecture: x86_64`, which dpkg refuses on
# Debian ("package architecture (x86_64) does not match system (amd64)")
# and the install silently stops. Prints the installable .deb path.
fix_deb_arch() {
    _deb="$1"
    _arch=$(dpkg-deb -f "$_deb" Architecture 2>/dev/null | head -1)
    case "$_arch" in
        x86_64) _new=amd64 ;;
        any)    _new=all ;;
        *)      echo "$_deb"; return 0 ;;
    esac
    _out="${_deb%.deb}.fixed.deb"
    _dir=$(mktemp -d 2>/dev/null) || { echo "$_deb"; return 0; }
    if ! dpkg-deb -R "$_deb" "$_dir" >/dev/null 2>&1; then
        rm -rf "$_dir"; echo "$_deb"; return 0
    fi
    sed -i "s/^Architecture:.*/Architecture: $_new/" "$_dir/DEBIAN/control" 2>/dev/null
    dpkg-deb --build --root-owner-group "$_dir" "$_out" >/dev/null 2>&1
    rm -rf "$_dir"
    if [ -f "$_out" ]; then echo "$_out"; else echo "$_deb"; fi
}

# Extract a PKGBUILD array (depends/makedepends/checkdepends) into plain
# names without version constraints.
parse_pkgbuild_arr() {
    awk -v key="$1" '
        $0 ~ ("^[[:space:]]*" key "=") {
            f=1
            line=$0
            sub(("^[[:space:]]*" key "="), "", line)
            print line
            if (line ~ /\)/) exit
            next
        }
        f {
            print
            if ($0 ~ /\)/) exit
        }
    ' PKGBUILD \
        | tr -d '()"' | tr -d "'" | tr ' \t' '\n' \
        | grep -v '^$' | sed 's/>=.*//;s/<=.*//;s/>.*//;s/<.*//;s/=.*//'
}

# Install a PKGBUILD's depends/makedepends/checkdepends via apt (makedeb -s
# only reliably syncs `depends`, and AUR packages like yay list build tools
# in makedepends). Arch names are mapped to Debian ones where needed.
install_aur_deps() {
    for dep in $(parse_pkgbuild_arr depends) \
               $(parse_pkgbuild_arr makedepends) \
               $(parse_pkgbuild_arr checkdepends); do
        [ -n "$dep" ] || continue
        if apt-cache show "$dep" >/dev/null 2>&1; then
            apt-get install -y -qq "$dep" || true
        else
            alt=$(map_aur_dep "$dep")
            [ -n "$alt" ] && apt-get install -y -qq $alt || true
        fi
    done
}

# Strip Arch version constraints (pacman>=7.1 -> pacman) and report whether
# a dep is a soname dep (libssl.so) that maps to a system library.
normalize_dep() {
    printf '%s\n' "$1" | sed 's/[<>=].*//'
}
is_soname_dep() {
    case "$1" in *.so|*.so.*) return 0 ;; *) return 1 ;; esac
}
# A soname dep is satisfied when the linker knows the library.
soname_present() {
    LD=$(command -v ldconfig 2>/dev/null || echo /sbin/ldconfig)
    "$LD" -p 2>/dev/null | grep -q "$(basename "$1" | sed 's/\.so.*/.so/')"
}

NEED_ROOT=1
# Global flags (--noconfirm etc.) may come BEFORE the operation
# (makepkg prepends PACMAN_OPTS). Strip them so $1 is the operation.
while [ "$1" = "--noconfirm" ] || [ "$1" = "--disable-download-timeout" ] || [ "$1" = "--noprogressbar" ]; do
    shift
done
case "$1" in
    -Q*|-Ss*|-Si*|-T*|-V|--version|-h|--help|help|"") NEED_ROOT=0 ;;
esac
[ "$(id -u)" = 0 ] || { [ $NEED_ROOT = 0 ] || exec sudo -E "$0" "$@"; }

case "$1" in
    -V|--version)
        echo "pacman (zyvun OS wrapper) $(. /etc/os-release 2>/dev/null; echo "$VERSION_ID")"
        echo "Debian/apt frontend with AUR support via makedeb"
        ;;
    -S)
        shift
        skip_next=""
        for pkg in "$@"; do
            # yay/paru pass pacman flags here; they are accepted and
            # ignored (--needed: apt-get install of an installed package is
            # already a no-op; --asdeps: recorded below). --config takes a
            # value that must be skipped too.
            if [ "$skip_next" = 1 ]; then skip_next=""; continue; fi
            case "$pkg" in
                --config|--root|--dbpath|--cachedir) skip_next=1; continue ;;
                --asdeps|--needed|--noconfirm|--noprogressbar|--disable-download-timeout|--overwrite=*|--) continue ;;
            esac
            # Normalize Arch dep names: strip version constraints and skip
            # soname deps (virtual — the library ships with its package).
            pkg=$(normalize_dep "$pkg")
            if is_soname_dep "$pkg"; then
                soname_present "$pkg" || echo "  [!] unsatisfied soname dep: $pkg (no matching library)" >&2
                continue
            fi
            if apt-cache show "$pkg" >/dev/null 2>&1; then
                apt-get install -y "$pkg"
            else
                echo "-> '$pkg' is not in the Debian repos - building from AUR..."
                tmp="/tmp/aur-$pkg"
                rm -rf "$tmp"
                # AUR rate-limits per IP (HTTP 429) and git can fail transiently —
                # retry a few times with backoff instead of failing outright.
                for attempt in 1 2 3; do
                    git clone --depth 1 "https://aur.archlinux.org/$pkg.git" "$tmp" 2>/dev/null && break
                    echo "  [!] AUR clone attempt $attempt failed - retrying in 10s..."
                    rm -rf "$tmp"
                    sleep 10
                done
                [ -d "$tmp/.git" ] || { echo "  [!] AUR clone failed after 3 attempts: $pkg" >&2; continue; }
                # A valid AUR repo must have a PKGBUILD at its root. Without
                # this check, a broken/partial clone (or a wrong name) fails
                # later inside makepkg with a confusing
                # "PKGBUILD does not exist" error.
                if [ ! -f "$tmp/PKGBUILD" ]; then
                    echo "  [!] AUR repo for '$pkg' has no PKGBUILD — wrong package name or AUR returned an empty repo" >&2
                    rm -rf "$tmp"
                    continue
                fi
                # Install deps first (makedeb -s only syncs `depends`;
                # AUR packages like yay list build tools in makedepends).
                (cd "$tmp" && install_aur_deps)
                # makepkg/makedeb refuse to run as root — always drop to a
                # non-root user for the build. Prefer the invoking user when
                # we came through sudo; fall back to zyvun for root logins
                # (a root login must NOT run makedeb itself - it would refuse
                # and AUR installs would break). makedeb -s sudo's for deps.
                build_user="${SUDO_USER:-}"
                if [ "$(id -u)" = 0 ]; then
                    [ -n "$build_user" ] || build_user=zyvun
                    if ! id "$build_user" >/dev/null 2>&1; then
                        build_user=zyvun
                    fi
                    chown -R "$build_user" "$tmp"
                    runuser -u "$build_user" -- sh -c "cd '$tmp' && makedeb -si --no-confirm"
                else
                    (cd "$tmp" && makedeb -si --no-confirm)
                fi
                # Guarantee "installed = runnable": makedeb's own install
                # step can fail after a successful build (its makedeb-rs
                # aborts on some consoles), leaving a built .deb that was
                # never installed. Install any built .debs directly as a
                # fallback, then verify the package is actually present.
                if ! dpkg -s "$pkg" >/dev/null 2>&1; then
                    for DEB in "$tmp"/*.deb; do
                        [ -f "$DEB" ] || continue
                        FIXED=$(fix_deb_arch "$DEB")
                        dpkg -i "$FIXED" 2>/dev/null \
                            || dpkg -i --force-depends "$FIXED" 2>/dev/null \
                            || dpkg -i --force-architecture --force-depends "$FIXED" 2>/dev/null \
                            || true
                    done
                fi
                if dpkg -s "$pkg" >/dev/null 2>&1; then
                    record_aur_pkg "$pkg"
                    command -v "$pkg" >/dev/null 2>&1 || \
                        echo "  [!] '$pkg' installed but no '$pkg' binary on PATH" >&2
                else
                    echo "  [!] install failed for '$pkg' (no deb produced?)" >&2
                fi
            fi
        done
        ;;
    -U)
        # Install locally built Arch packages (.pkg.tar.zst, makepkg output).
        # This is what makes AUR helpers (yay/paru) work natively: they build
        # with makepkg and hand the result to `pacman -U`. The archive is
        # converted on the fly to a .deb and installed via dpkg.
        shift
        skip_next=""
        for f in "$@"; do
            if [ "$skip_next" = 1 ]; then skip_next=""; continue; fi
            case "$f" in
                --config|--root|--dbpath|--cachedir) skip_next=1; continue ;;
                --asdeps|--needed|--noconfirm|--noprogressbar|--disable-download-timeout|--overwrite=*|--) continue ;;
            esac
            [ -f "$f" ] || { echo "error: package not found: $f" >&2; continue; }
            pkginfo=$(bsdtar -xOf "$f" .PKGINFO 2>/dev/null || true)
            pkgname=$(printf '%s\n' "$pkginfo" | sed -n 's/^pkgname = //p' | head -1)
            [ -n "$pkgname" ] || { echo "error: '$f' is not an Arch package" >&2; continue; }
            pkgver=$(printf '%s\n' "$pkginfo" | sed -n 's/^pkgver = //p' | head -1)
            pkgdesc=$(printf '%s\n' "$pkginfo" | sed -n 's/^pkgdesc = //p' | head -1)
            pkgarch=$(printf '%s\n' "$pkginfo" | sed -n 's/^arch = //p' | head -1)
            case "$pkgarch" in x86_64) pkgarch=amd64 ;; any) pkgarch=all ;; esac
            deps=""
            for d in $(printf '%s\n' "$pkginfo" | sed -n 's/^depend = //p' | sed 's/[<>=].*//' | tr '\n' ' '); do
                if apt-cache show "$d" >/dev/null 2>&1 || dpkg -s "$d" >/dev/null 2>&1; then
                    deps="$deps $d"
                else
                    alt=$(map_aur_dep "$d")
                    if [ -n "$alt" ]; then
                        deps="$deps $alt"
                    else
                        echo "  [!] $pkgname: skipping unresolvable dep '$d'" >&2
                    fi
                fi
            done
            tmp="/tmp/pacman-u-$pkgname"
            rm -rf "$tmp"; mkdir -p "$tmp"
            bsdtar -xf "$f" -C "$tmp" 2>/dev/null || { echo "error: extract failed: $f" >&2; continue; }
            rm -f "$tmp/.PKGINFO" "$tmp/.MTREE" "$tmp/.INSTALL" "$tmp/.BUILDINFO" 2>/dev/null || true
            mkdir -p "$tmp/DEBIAN"
            {
                echo "Package: $pkgname"
                echo "Version: $pkgver"
                echo "Architecture: ${pkgarch:-all}"
                echo "Maintainer: zyvun OS <os@webnotes.work>"
                echo "Description: ${pkgdesc:-AUR package $pkgname}"
                [ -n "$deps" ] && echo "Depends:${deps}"
            } > "$tmp/DEBIAN/control"
            chmod 755 "$tmp/DEBIAN/control" 2>/dev/null || true
            dpkg-deb --build --root-owner-group "$tmp" "/tmp/$pkgname.deb" >/dev/null 2>&1
            FIXED=$(fix_deb_arch "/tmp/$pkgname.deb")
            if dpkg -i "$FIXED" 2>/dev/null \
                || dpkg -i --force-architecture --force-depends "$FIXED" 2>/dev/null; then
                record_aur_pkg "$pkgname"
            else
                echo "error: install failed for $pkgname" >&2
            fi
            rm -rf "$tmp" "/tmp/$pkgname.deb" "${FIXED:-/dev/null}" 2>/dev/null || true
        done
        ;;
    -T)
        # Print the packages among the arguments that are NOT installed
        # (yay uses this to check which dependencies are missing).
        # Real pacman exits 127 when any are missing — makepkg's dependency
        # resolver checks that exit code, so match it. Version constraints
        # are stripped (pacman>=7.1 -> pacman); soname deps (libssl.so) are
        # checked against the linker cache.
        shift
        missing=0
        for p in "$@"; do
            case "$p" in -*) continue ;; esac
            [ -n "$p" ] || continue
            p=$(normalize_dep "$p")
            if is_soname_dep "$p"; then
                if ! soname_present "$p"; then
                    echo "$p"
                    missing=1
                fi
                continue
            fi
            if ! dpkg -s "$p" >/dev/null 2>&1; then
                echo "$p"
                missing=1
            fi
        done
        [ $missing = 0 ] || exit 127
        ;;
    -D)
        # Dependency marking (--asdeps/--asexplicit) — not tracked on the
        # apt side; accept silently so helpers keep working.
        exit 0
        ;;
    -Sy)
        apt-get update
        ;;
    -Su)
        apt-get upgrade
        ;;
    -Syu|-Suy)
        # Full system update: apt packages AND the zyvun release layer,
        # via zyvun-update --apply (which checks /api/os/latest).
        if command -v zyvun-update >/dev/null 2>&1; then
            exec zyvun-update --apply
        elif command -v promptli-update >/dev/null 2>&1; then
            exec promptli-update --apply
        fi
        apt-get update && apt-get upgrade
        ;;
    -Ss)
        apt-cache search "$2"
        ;;
    -Si)
        apt-cache show "$2"
        ;;
    -Q)
        dpkg -l | grep '^ii'
        ;;
    -Qq)
        dpkg-query -W -f='${Package}\n' 2>/dev/null
        ;;
    -Qm)
        # Foreign (AUR-built) packages.
        cat /var/lib/zyvun/aur-pkgs 2>/dev/null
        ;;
    -Qi)
        shift
        # AUR helpers sometimes probe with an empty package name; answer
        # nothing and succeed so their exit codes stay clean.
        [ -n "${1:-}" ] || exit 0
        dpkg -s "$1" 2>/dev/null || { echo "error: package '$1' was not found" >&2; exit 1; }
        ;;
    -Qo)
        shift
        [ -n "${1:-}" ] || exit 0
        dpkg -S "$1" 2>/dev/null || { echo "error: No package owns $1" >&2; exit 1; }
        ;;
    -Qs)
        dpkg -l | grep "${2:-}"
        ;;
    -R|-Rns|-Rs|-Rdd)
        shift
        apt-get remove "$@"
        ;;
    -Sc)
        apt-get clean
        ;;
    -h|--help|help|"")
        cat << 'HELP'
pacman (zyvun OS wrapper)

zyvun OS is Debian-based, so packages install through apt. AUR packages
are built from PKGBUILDs with makedeb — or natively with makepkg + yay
(`pacman -U` converts makepkg's .pkg.tar.zst to a .deb on install).

  pacman -S <pkg>     install (Debian repo first, then AUR build)
  pacman -U <file>    install a locally built .pkg.tar.zst (yay/paru)
  pacman -V           show version
  pacman -Sy          apt update
  pacman -Su          apt upgrade
  pacman -Syu         apt update + upgrade (+ zyvun release layer)
  pacman -Ss <query>  search
  pacman -Si <pkg>    show package details
  pacman -Q           list installed packages
  pacman -Qq          list installed package names
  pacman -Qm          list AUR-built packages
  pacman -Qi <pkg>    show installed package details
  pacman -Qo <file>   which package owns a file
  pacman -Qs <query>  search installed packages
  pacman -T <pkg...>  print which of these packages are missing
  pacman -R <pkg>     remove
  pacman -Sc          clear the apt cache

For direct apt use: apt install <pkg>.
HELP
        ;;
    *)
        echo "unknown operation '$1' - run: pacman --help" >&2
        exit 1
        ;;
esac
X

# ── Rust installer + updater ────────────────────────────────
# The installer is built from zyvun-installer/ (Cargo) and installed as:
#   /usr/local/bin/zyvun-install   (TUI installer)
#   /usr/local/bin/zyvun-update    (hardlink/copy — dispatches via argv[0])
#
# Source: prefer the newest of (repo-root checked binary, cargo release
# build); allow explicit override via env. Choosing the stale of the two
# would silently ship an old installer — use mtime to pick.
INSTALLER_SRC="${PROMPTLI_INSTALLER_BIN:-$SCRIPT_DIR_REPO/zyvun-install}"
CARGO_INSTALLER="$SCRIPT_DIR_REPO/zyvun-installer/target/release/zyvun-install"
if [ -f "$CARGO_INSTALLER" ] && { [ ! -f "$INSTALLER_SRC" ] || [ "$CARGO_INSTALLER" -nt "$INSTALLER_SRC" ]; }; then
    INSTALLER_SRC="$CARGO_INSTALLER"
fi
if [ -f "$INSTALLER_SRC" ]; then
    cp "$INSTALLER_SRC" "$INCLUDES/usr/local/bin/zyvun-install"
    cp "$INSTALLER_SRC" "$INCLUDES/usr/local/bin/zyvun-update"
    chmod +x "$INCLUDES/usr/local/bin/zyvun-install" "$INCLUDES/usr/local/bin/zyvun-update"
    echo "[✓] Bundled Rust installer from $INSTALLER_SRC"
else
    echo "[!] Warning: installer binary not found at $INSTALLER_SRC (run cargo build --release first)"
fi

# ── pkx: one fast package installer (apt + AUR + more) ──────
# Ships in EVERY edition as /usr/local/bin/pkx. Built from pkx/ (Cargo).
PKX_SRC="${PROMPTLI_PKX_BIN:-$SCRIPT_DIR_REPO/pkx/target/release/pkx}"
if [ -f "$PKX_SRC" ]; then
    cp "$PKX_SRC" "$INCLUDES/usr/local/bin/pkx"
    chmod +x "$INCLUDES/usr/local/bin/pkx"
    echo "[✓] Bundled pkx package installer from $PKX_SRC"
else
    echo "[!] Warning: pkx binary not found at $PKX_SRC (run cargo build --release in pkx/ first)"
fi

# ── Vendored packages (makedeb .deb for AUR support) ────
if [ -d "$SCRIPT_DIR_REPO/vendor" ]; then
    mkdir -p "$INCLUDES/opt/zyvun/vendor"
    cp -r "$SCRIPT_DIR_REPO/vendor/." "$INCLUDES/opt/zyvun/vendor/"
    echo "[✓] Bundled vendor/ (makedeb etc.)"
fi

# ── Optional custom performance kernel (kernel/build_kernel.sh) ──
# Opt-in: PROMPTLI_KERNEL_DEB=/path/linux-image-*-zyvun_*.deb
# The chroot hook installs it and drops Debian's kernel so the ISO ships
# exactly one kernel (the custom one).
if [ -n "${PROMPTLI_KERNEL_DEB:-}" ]; then
    if [ ! -f "$PROMPTLI_KERNEL_DEB" ]; then
        echo "error: PROMPTLI_KERNEL_DEB not found: $PROMPTLI_KERNEL_DEB" >&2
        exit 1
    fi
    mkdir -p "$INCLUDES/opt/zyvun/vendor"
    cp "$PROMPTLI_KERNEL_DEB" "$INCLUDES/opt/zyvun/vendor/zyvun-kernel.deb"
    PROMPTLI_KERNEL_SHIPPED=1
    echo "[✓] Custom kernel bundled: $(basename "$PROMPTLI_KERNEL_DEB")"
fi

# ── OS identity: zyvun OS, not "Debian" ────────────────
mkdir -p "$INCLUDES/etc" "$INCLUDES/usr/lib/os-release"
cat > "$INCLUDES/etc/os-release" << X
PRETTY_NAME="zyvun OS ${VERSION} (${EDITION_NAME})"
NAME="zyvun OS"
VERSION_ID="${VERSION}"
VERSION="${VERSION} (${EDITION_NAME})"
VERSION_CODENAME=l1-433
ID=zyvun
ID_LIKE=debian
VARIANT="${EDITION_NAME}"
VARIANT_ID=edition-${EDITION}
HOME_URL="https://webnotes.work/os"
SUPPORT_URL="https://webnotes.work/os"
BUG_REPORT_URL="https://github.com/c4mandry/PromptLi_os/issues"
LOGO=zyvun
ANSI_COLOR="38;2;187;154;247"
X
ln -sf /etc/os-release "$INCLUDES/usr/lib/os-release"

# ── Branding guard: Debian's base-files rewrites /etc/os-release back to
# "Debian GNU/Linux 13" on every apt upgrade. Keep a pristine zyvun copy
# and restore it whenever the ID check fails (apt hook + boot-time oneshot).
mkdir -p "$INCLUDES/etc/zyvun" "$INCLUDES/etc/apt/apt.conf.d" \
         "$INCLUDES/usr/lib/systemd/system" "$INCLUDES/etc/systemd/system/multi-user.target.wants"
cp "$INCLUDES/etc/os-release" "$INCLUDES/etc/zyvun/zyvun-os-release"
cat > "$INCLUDES/usr/local/bin/zyvun-os-release-restore" << 'X'
#!/bin/sh
# Re-assert zyvun branding if something replaced /etc/os-release
# (Debian's base-files package does exactly that on apt upgrades).
# Keeps any fast/norm mode marker the user has set.
if grep -q '^ID=zyvun$' /etc/os-release 2>/dev/null; then
    exit 0
fi
mode=""
# Current marker location, plus the legacy promptli one for machines that
# updated from a pre-rename release.
[ -e /etc/zyvun/fast ] || [ -e /etc/promptli/fast ] && mode=" fast"
[ -e /etc/zyvun/norm ] || [ -e /etc/promptli/norm ] && mode=" norm"
cp /etc/zyvun/zyvun-os-release /etc/os-release
if [ -n "$mode" ]; then
    sed -i -E "s/^(PRETTY_NAME|VERSION)=\"([^\"]*)\"/\1=\"\2${mode}\"/" /etc/os-release
fi
X
chmod +x "$INCLUDES/usr/local/bin/zyvun-os-release-restore"
cat > "$INCLUDES/etc/apt/apt.conf.d/99zyvun-os-release" << 'X'
DPkg::Post-Invoke {"/usr/local/bin/zyvun-os-release-restore || true";};
X
cat > "$INCLUDES/usr/lib/systemd/system/zyvun-os-release.service" << 'X'
[Unit]
Description=Restore zyvun OS branding in /etc/os-release
After=local-fs.target
Before=systemd-user-sessions.service getty.target
ConditionPathExists=/etc/zyvun/zyvun-os-release

[Service]
Type=oneshot
ExecStart=/usr/local/bin/zyvun-os-release-restore

[Install]
WantedBy=multi-user.target
X
ln -sf /usr/lib/systemd/system/zyvun-os-release.service \
       "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvun-os-release.service"

# ── Console login notice (MOTD + /etc/issue) ─────────────
SHELL_NAME=$(basename "$DEFAULT_SHELL")
mkdir -p "$INCLUDES/etc"
cat > "$INCLUDES/etc/motd" << X

  zyvun OS ${VERSION} (${EDITION_NAME}) - minimal server-focused Debian

  Packages:   pkx install pkg    (apt + AUR in one command)
  Search:     pkx search pkg     Update:  pkx update
  Installer:  zyvun-install   Shell:   ${SHELL_NAME}
  Terminal:   zyvun-term     Docs:    https://webnotes.work/os

X
# Export the version for the Rust installer/updater (reads ZYVUN_VERSION).
mkdir -p "$INCLUDES/etc/profile.d"
printf 'export ZYVUN_VERSION=%s\n' "$VERSION" > "$INCLUDES/etc/profile.d/zyvun-version.sh"
# Admin tools on the PATH for every shell (bash included in FAST mode),
# Arch-style: /usr/sbin and friends are part of the normal user PATH.
cat > "$INCLUDES/etc/profile.d/zyvun-path.sh" << 'X'
case ":$PATH:" in
    *:/usr/local/sbin:*) ;;
    *) PATH="/usr/local/sbin:/usr/sbin:/sbin:$PATH" ;;
esac
export PATH
X
cat > "$INCLUDES/etc/issue" << 'X'
\S{PRETTY_NAME} \n \l

X

# ── zyvun-v: every zyvun component and its version, one command ──
cat > "$INCLUDES/usr/local/bin/zyvun-v" << 'X'
#!/bin/sh
# zyvun-v — show every zyvun OS component and its version.
. /etc/os-release 2>/dev/null

printf 'zyvun OS %s\n' "${PRETTY_NAME:-unknown}"
printf '  OS       : %s (%s)\n' "${VERSION_ID:-unknown}" "${VARIANT:-unknown}"
printf '  Codename : %s\n' "${VERSION_CODENAME:-unknown}"
printf '  Kernel   : %s\n' "$(uname -r)"
printf '  pkx      : %s\n' "$(pkx --version 2>/dev/null || echo 'not installed')"
if command -v pacman >/dev/null 2>&1; then
    printf '  pacman   : %s\n' "$(pacman -V 2>/dev/null | head -1)"
else
    printf '  pacman   : not installed\n'
fi
printf '  installer: zyvun-install %s\n' "${VERSION_ID:-unknown}"
if command -v duxdm >/dev/null 2>&1; then
    DUX=$(duxdm --version 2>/dev/null | head -1)
    printf '  duxdm    : %s\n' "${DUX:-unknown}"
else
    printf '  duxdm    : not installed\n'
fi
if command -v zsh >/dev/null 2>&1; then
    printf '  shell    : %s\n' "$(zsh --version 2>/dev/null)"
elif command -v fish >/dev/null 2>&1; then
    printf '  shell    : %s\n' "$(fish --version 2>/dev/null)"
else
    printf '  shell    : dash\n'
fi
X
chmod +x "$INCLUDES/usr/local/bin/zyvun-v"

# ── Bootloader identity on installed systems ─────────────
# A literal GRUB_DISTRIBUTOR (not Debian's os-release subshell) so
# update-grub never produces a "Debian GNU/Linux" menu title, and a
# patched 10_linux (see the customize hook) drops the " GNU/Linux"
# suffix from menu entries: the installed menu reads
# "zyvun OS, with Linux <version>".
mkdir -p "$INCLUDES/etc/default"
cat > "$INCLUDES/etc/default/grub" << 'X'
# zyvun OS GRUB defaults.
GRUB_DEFAULT=0
GRUB_TIMEOUT=5
GRUB_DISTRIBUTOR="zyvun OS"
GRUB_CMDLINE_LINUX_DEFAULT="quiet"
GRUB_CMDLINE_LINUX=""
X

# ── Kernel/network hardening + latency tuning (sysctl) ────
# Applied on both the live system and every installed system. Values follow
# the kernel self-protection project (KSPP) recommendations plus BBR/zswap
# tuning. See kernel/SECURITY-AUDIT.md.
mkdir -p "$INCLUDES/etc/sysctl.d"
cat > "$INCLUDES/etc/sysctl.d/90-zyvun.conf" << 'X'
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

# ── Latency / throughput (BBR pacing + zswap) ──
net.core.default_qdisc = fq
vm.swappiness = 100
X

# ── Shells: zsh setup (editions 1/3), fish (edition 4), nothing (2) ──
if [ "$EDITION" = 1 ] || [ "$EDITION" = 3 ]; then

# ── fastfetch: custom zyvun logo + identity ───────────
mkdir -p "$INCLUDES/etc/fastfetch" "$INCLUDES/etc/skel/.config/fastfetch"
cat > "$INCLUDES/etc/fastfetch/config.jsonc" << 'X'
// zyvun OS fastfetch config — custom logo + clean output.
// Monochrome logo: pin color 1 to the terminal default and disable bold
// (brightColor) — the art renders in plain foreground color. The logo width
// is capped so the info block sits NEXT to it (horizontal) even on an
// 80-column console.
{
    "$schema": "https://github.com/fastfetch-cli/fastfetch/raw/dev/doc/json_schema.json",
    "logo": {
        "type": "data",
        "source": "::::::::: :::   ::: :::     ::: :::    ::: ::::    :::\n          :+:  :+:   :+: :+:     :+: :+:    :+: :+:+:   :+:\n        +:+    +:+  +:+  +:+     +:+  +:+    +:+  :+:+:+  +:+\n      +#+      +#++:   +#+     +#+   +#+    +#+   +#+ +#+ +#\n    +#+        +#+     +#+   +#+    +#+    +#+   +#+  +#+#+#\n  #+#         #+#      #+#+#+#     #+#    #+#    #+#   #+#+#\n#########    ###        ###      ########     ###    ####",
        "padding": { "left": 0, "right": 1 },
        "position": "left",
        "color": { "1": "default" }
    },
    "display": {
        "separator": " -> ",
        "brightColor": false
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

# ── zsh: Robert's config (envaouros2026) + zyvun additions ──
# Oh My Zsh + agnoster (black & white override) + starship on real terminals;
# the plain Linux console (TERM=linux) falls back to a clean ASCII prompt so
# powerline glyphs never render as boxes at the physical login screen.
mkdir -p "$INCLUDES/etc/zsh" "$INCLUDES/etc/skel"
cat > "$INCLUDES/etc/zsh/zshrc" << 'X'
# zyvun OS — zsh config from c4mandry/envaouros2026 (Oh My Zsh + agnoster
# B&W + starship), with zyvun additions (sbin PATH, autostart, fzf/zoxide)
# and a TERM=linux fallback prompt for the plain console.

# --- PERFORMANCE OPTIMIZATIONS ---
DISABLE_AUTO_UPDATE="true"
DISABLE_MAGIC_FUNCTIONS="true"
ZSH_DISABLE_COMPFIX="true"

# Cache completions aggressively
autoload -Uz compinit
if [ -f ~/.zcompdump ] && [ "$(date +'%j')" = "$(date -r ~/.zcompdump +'%j')" ]; then
    compinit -C
else
    compinit
fi

# --- PATH CONFIGURATION ---
export PATH="$HOME/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
# zyvun: admin tools on the PATH (guarded against duplicates).
case ":$PATH:" in
    *:/usr/local/sbin:*) ;;
    *) export PATH="/usr/local/sbin:/usr/sbin:/sbin:$PATH" ;;
esac

# --- OH MY ZSH SETUP ---
export ZSH="/usr/share/oh-my-zsh"

# Set ZSH_THEME to empty on the plain Linux console (powerline glyphs have
# no font there); agnoster everywhere else (real terminal emulators).
if [[ "$TERM" == "linux" ]]; then
    ZSH_THEME=""
else
    ZSH_THEME="agnoster"
fi

# --- PLUGINS (syntax highlighting must be last) ---
plugins=(
  git
  zsh-autosuggestions
  zsh-syntax-highlighting
)

if [ -f "$ZSH/oh-my-zsh.sh" ]; then
    source "$ZSH/oh-my-zsh.sh"
fi

# --- AUTOSUGGEST SETTINGS ---
ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE="fg=#666666"
ZSH_AUTOSUGGEST_BUFFER_MAX_SIZE="20"
ZSH_AUTOSUGGEST_USE_ASYNC=1

# --- SHELL OPTIONS ---
setopt AUTO_CD              # Type a directory name to cd into it directly
setopt AUTO_PUSHD           # Push visited dirs to stack
setopt PUSHD_IGNORE_DUPS    # Don't store duplicate dirs in stack
setopt HIST_IGNORE_ALL_DUPS # Don't record duplicate commands in history
setopt HIST_SAVE_NO_DUPS    # Don't write duplicate commands to history file
setopt HIST_REDUCE_BLANKS   # Remove superfluous blanks from history items
setopt SHARE_HISTORY        # Share history across all active zsh terminals

# History configuration
HISTFILE=~/.zsh_history
HISTSIZE=10000
SAVEHIST=10000

# Fix Space key behavior completely
bindkey " " self-insert
bindkey -M emacs " " self-insert
bindkey -M viins " " self-insert

# --- LAZY LOAD SSH AGENT ---
function _load_ssh_agent() {
    if [ -z "$SSH_AUTH_SOCK" ]; then
        eval "$(ssh-agent -s)" > /dev/null
        ssh-add 2>/dev/null
    fi
}
autoload -U add-zsh-hook
add-zsh-hook precmd _load_ssh_agent

# --- USEFUL ALIASES ---
alias ..="cd .."
alias ...="cd ../.."
alias ....="cd ../../.."
alias ls="ls --color=auto"
alias ll="ls -l"
alias la="ls -la"
alias grep="grep --color=auto"

# Reload configuration quickly
alias reload="source ~/.zshrc"

# --- SOURCE GLOBAL ALIASES LAST ---
[ -f ~/.zsh_aliases ] && source ~/.zsh_aliases

# --- zyvun autostart (sourced once per login shell) ---
# Drop executable scripts in /etc/zyvun/autostart.d/ (system-wide) or
# ~/.config/zyvun/autostart.d/ (user) — they run in zsh login shells.
# (fastfetch runs from here; the envaouros2026 bare `fastfetch` call is
# covered by this to avoid double-printing.)
if [[ -o login && -z "$PROMPTLI_AUTOSTART_RAN" ]]; then
    export PROMPTLI_AUTOSTART_RAN=1
    for f in /etc/zyvun/autostart.d/*(N.x) ~/.config/zyvun/autostart.d/*(N.x); do
        source "$f"
    done
fi

# --- fzf + zoxide (zyvun extras) ---
if command -v zoxide >/dev/null 2>&1; then
    eval "$(zoxide init zsh)"
fi
if command -v fzf >/dev/null 2>&1; then
    source /usr/share/doc/fzf/examples/key-bindings.zsh 2>/dev/null
fi

# --- Force Agnoster theme into Black & White (real terminals only) ---
if [[ "$TERM" != "linux" ]]; then
    prompt_segment() {
      local bg fg
      [[ -n $1 ]] && bg="%K{$1}" || bg="%k"
      [[ -n $2 ]] && fg="%F{$2}" || fg="%f"
      if [[ $CURRENT_BG != 'NONE' && $1 != $CURRENT_BG ]]; then
        echo -n " %{$bg%F{$CURRENT_BG}%}$SEGMENT_SEPARATOR%{$fg%} "
      else
        echo -n "%{$bg$fg%} "
      fi
      CURRENT_BG=$1
      [[ -n $3 ]] && echo -n "$3"
    }

    # Override segment colors to dark grey, mid grey, white
    AGNOSTER_CONTEXT_BG="235"
    AGNOSTER_CONTEXT_FG="white"
    AGNOSTER_DIR_BG="238"
    AGNOSTER_DIR_FG="white"
    AGNOSTER_GIT_BG="242"
    AGNOSTER_GIT_FG="black"

    if command -v starship >/dev/null 2>&1; then
        eval "$(starship init zsh)"
    fi
fi

# --- Plain-console prompt (TERM=linux): pure ASCII, perfect spacing ---
if [[ "$TERM" == "linux" ]]; then
    # Make sure the console cursor is visible and blinking on this VT
    # (guards against a stray cursor-hide leaving the shell cursorless).
    printf '\033[?25;12h'
    autoload -Uz vcs_info
    precmd() { vcs_info }
    zstyle ':vcs_info:git:*' formats '(%b)'
    zstyle ':vcs_info:*' enable git
    setopt PROMPT_SUBST
    PROMPT='%B%F{green}%n@%m%f%b:%F{cyan}%~%f%F{yellow}${vcs_info_msg_0_}%f%(!.%F{red}#%f.%F{green}$%f) '
fi

# --- RED STDERR: error messages print in red, normal output untouched ---
if [[ -t 2 && "$TERM" != "dumb" ]]; then
  exec 2> >(while IFS= read -r line; do printf '\033[31m%s\033[0m\n' "$line"; done)
fi
X
cp "$INCLUDES/etc/zsh/zshrc" "$INCLUDES/etc/skel/.zshrc"

# ── Oh My Zsh + plugins + starship (system-wide) ─────────
# Robert's config expects $ZSH=/usr/share/oh-my-zsh with the git plugin
# (bundled) and zsh-autosuggestions + zsh-syntax-highlighting under
# custom/plugins. starship is fetched from its GitHub releases.
echo "  [*] Installing Oh My Zsh + plugins + starship..."
if [ ! -d "$INCLUDES/usr/share/oh-my-zsh" ]; then
    git clone --depth 1 https://github.com/ohmyzsh/ohmyzsh.git "$INCLUDES/usr/share/oh-my-zsh" 2>/dev/null         || { echo "  [!] oh-my-zsh clone failed (network?)"; rm -rf "$INCLUDES/usr/share/oh-my-zsh"; }
fi
if [ -d "$INCLUDES/usr/share/oh-my-zsh" ]; then
    mkdir -p "$INCLUDES/usr/share/oh-my-zsh/custom/plugins"
    [ -d "$INCLUDES/usr/share/oh-my-zsh/custom/plugins/zsh-autosuggestions" ] ||         git clone --depth 1 https://github.com/zsh-users/zsh-autosuggestions.git             "$INCLUDES/usr/share/oh-my-zsh/custom/plugins/zsh-autosuggestions" 2>/dev/null || true
    [ -d "$INCLUDES/usr/share/oh-my-zsh/custom/plugins/zsh-syntax-highlighting" ] ||         git clone --depth 1 https://github.com/zsh-users/zsh-syntax-highlighting.git             "$INCLUDES/usr/share/oh-my-zsh/custom/plugins/zsh-syntax-highlighting" 2>/dev/null || true
    echo "  [✓] Oh My Zsh installed"
else
    echo "  [!] Oh My Zsh unavailable — zshrc falls back gracefully"
fi
if [ ! -f "$INCLUDES/usr/local/bin/starship" ]; then
    STARSHIP_TARBALL="$BUILD_DIR/starship.tar.gz"
    wget -q --timeout=60 -O "$STARSHIP_TARBALL"         "https://github.com/starship/starship/releases/latest/download/starship-x86_64-unknown-linux-musl.tar.gz" 2>/dev/null         && tar -xzf "$STARSHIP_TARBALL" -C "$INCLUDES/usr/local/bin" starship 2>/dev/null         && chmod +x "$INCLUDES/usr/local/bin/starship"         && echo "  [✓] starship installed"         || echo "  [!] starship download failed (network?)"
    rm -f "$STARSHIP_TARBALL"
fi

elif [ "$EDITION" = 4 ]; then

# Edition 4: fish config — plain, fast, with a console-friendly prompt.
mkdir -p "$INCLUDES/etc/fish/conf.d" "$INCLUDES/etc/fastfetch" "$INCLUDES/etc/skel/.config/fastfetch"
cat > "$INCLUDES/etc/fish/conf.d/zyvun.fish" << 'X'
# zyvun OS (Fast edition) — fish config.
# Plain prompt that renders everywhere (no powerline glyphs on tty1).
function fish_prompt
    set -l last_status $status
    set_color green; echo -n (whoami)@(hostname -s)
    set_color cyan; echo -n ' ' (prompt_pwd)
    set_color normal
    if test $last_status -ne 0
        set_color red; echo -n ' ✗'; set_color normal
    end
    echo -n '> '
end

# zyvun autostart on login shells (fastfetch prints the system info).
if status is-login; and not set -q PROMPTLI_AUTOSTART_RAN
    set -gx PROMPTLI_AUTOSTART_RAN 1
    for f in /etc/zyvun/autostart.d/*.sh
        test -x $f; and sh $f
    end
end

# Useful aliases (keep the zsh muscle memory).
alias ..='cd ..'
alias ll='ls -l'
alias la='ls -la'
alias reload='exec fish'
X
# Fastfetch with the zyvun logo (monochrome, terminal default color).
# The SAME canonical art as the zsh config — never alter the logo.
cat > "$INCLUDES/etc/fastfetch/config.jsonc" << 'X'
{
    "logo": {
        "type": "data",
        "source": "⠀⠀⠀⠀⠀⢀⣠⣤⣶⣶⣿⣿⣿⣶⣶⣤⡀⠀⠀⠀⠀\n⠀⠀⠀⠀⣴⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣦⡀⠀⠀\n⠀⠀⠀⣼⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣧⠀⠀\n⠀⠀⢠⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⡄⠀\n⠀⠀⢸⣿⣿⣿⣿⣿⡏⢸⣿⣿⣿⣿⣿⣿⣿⣿⣿⡇⠀\n⠀⠀⠘⣿⣿⣟⡿⢿⣷⢸⠞⠛⢽⣾⣛⡟⣿⣿⣿⠁⠀\n⠀⠀⠀⠻⣿⡟⢶⡿⡿⠀⠀⠀⠀⠹⠯⠏⢸⣿⣿⠀⠀\n⠀⠀⠀⠀⠛⣾⡀⠀⠀⠀⠀⠀⠀⠀⠀⠀⣼⣿⡏⠀⠀\n⠀⠀⠀⠀⠀⣿⣿⣄⠀⠀⠈⠍⠀⠀⢀⣼⣿⣿⡇⠀⠀\n⠀⠀⠀⠀⠀⠈⠀⠘⢉⠖⠠⠤⠤⠀⠈⡌⣿⡏⠀⠀⠀\n⠀⠀⠀⠀⠀⢀⡠⠔⠊⠀⠀⠀⠀⠀⠀⠈⣿⡀⠀⠀⠀\n⠀⡠⠂⠉⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⣿⠈⠁⠂⢄\n⢰⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠘⣆⠀⠀⠈",
        "padding": { "left": 2 },
        "color": { "1": "default" }
    },
    "display": { "separator": " ➜ ", "brightColor": false },
    "modules": ["title", "separator", "os", "host", "kernel", "uptime", "packages", "shell", "cpu", "memory", "disk", "localip"]
}
X
cp "$INCLUDES/etc/fastfetch/config.jsonc" "$INCLUDES/etc/skel/.config/fastfetch/config.jsonc"

fi


# ── zyvun-term: plain-console enhancer ────────────────
# fbterm is NOT used anywhere: its keyboard input is broken on modern
# kernels. zyvun-term switches the console to UTF-8 + a Unicode font.
cat > "$INCLUDES/usr/local/bin/zyvun-term" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvun-term"
#!/bin/sh
# zyvun OS — console enhancer: UTF-8 mode + a Unicode-capable font on the
# plain Linux console, so the logo and Unicode render properly. fbterm is
# deliberately NOT used: its keyboard input is broken on modern kernels.
if [ "$(id -u)" != 0 ]; then
    exec sudo -E "$0" "$@"
fi
printf '\033%%G' > /dev/tty0 2>/dev/null || true
if command -v setupcon >/dev/null 2>&1; then
    setupcon --save 2>/dev/null || true
else
    setfont /usr/share/consolefonts/Uni2-Terminus16.psf.gz 2>/dev/null || \
    setfont /usr/share/consolefonts/Uni3-TerminusBold16.psf.gz 2>/dev/null || true
fi
echo "Console: UTF-8 mode, Unicode font active."
X

# ── zyvun-kb: switch console keymap AFTER login ────────
# The password prompt always runs on the US/POSIX layout (predictable). This
# switches the live console to a localized layout once you're in — so local
# characters work without ever risking a scrambled password prompt.
cat > "$INCLUDES/usr/local/bin/zyvun-kb" << 'X'; chmod +x "$INCLUDES/usr/local/bin/zyvun-kb"
#!/bin/sh
# zyvun OS — set the console keymap (after login).
#   zyvun-kb et      → Estonian
#   zyvun-kb us      → US (default, back to the login layout)
#   zyvun-kb         → show current layout
set -e
if [ "$(id -u)" != 0 ]; then exec sudo -E "$0" "$@"; fi
K="${1:-}"
if [ -z "$K" ]; then
    echo "Current console keymap: $(grep -m1 KEYMAP= /etc/vconsole.conf 2>/dev/null | cut -d= -f2)"
    exit 0
fi
# Validate BEFORE touching any config: a bogus layout would corrupt the
# console-setup cache and break the login keymap (the historical
# <ffffffff> keypress bug). loadkeys validates against real keymap files.
if command -v loadkeys >/dev/null 2>&1; then
    if ! loadkeys "$K" 2>/dev/null; then
        echo "Unknown keymap: $K (see /usr/share/keymaps)" >&2
        exit 1
    fi
fi
if grep -q '^KEYMAP=' /etc/vconsole.conf 2>/dev/null; then
    sed -i "s/^KEYMAP=.*/KEYMAP=$K/" /etc/vconsole.conf
else
    echo "KEYMAP=$K" >> /etc/vconsole.conf
fi
if command -v setupcon >/dev/null 2>&1 && [ -f /etc/default/keyboard ]; then
    sed -i "s/^XKBLAYOUT=.*/XKBLAYOUT=\"$K\"/" /etc/default/keyboard
    setupcon --save 2>/dev/null || true
fi
echo "Console keymap → $K"
X

# ── Autostart config system ──────────────────────────────
mkdir -p "$INCLUDES/etc/zyvun/autostart.d" "$INCLUDES/etc/skel/.config/zyvun/autostart.d"
cat > "$INCLUDES/etc/zyvun/autostart.d/10-welcome.sh" << 'X'
# zyvun autostart — runs in interactive login shells (zsh/fish).
# POSIX syntax so it works both sourced from zsh and run via sh from fish.
case "$-" in
    *i*) : ;;
    *) return 0 2>/dev/null || exit 0 ;;
esac
command -v fastfetch >/dev/null 2>&1 && fastfetch
X
chmod +x "$INCLUDES/etc/zyvun/autostart.d/10-welcome.sh"

# Apply the user's chosen (post-login) keymap on the local console only,
# if one was recorded by the installer at /etc/zyvun/keymap. The login
# console stays on US so the password prompt is always predictable.
cat > "$INCLUDES/etc/zyvun/autostart.d/15-keymap.sh" << 'X'
case "$-" in
    *i*) : ;;
    *) return 0 2>/dev/null || exit 0 ;;
esac
K=$(grep -m1 . /etc/zyvun/keymap 2>/dev/null || true)
if [ -n "$K" ] && [ "$K" != us ]; then
    tty | grep -q '^/dev/tty' && command -v zyvun-kb >/dev/null 2>&1 \
        && sudo -n zyvun-kb "$K" >/dev/null 2>&1 || true
fi
X
chmod +x "$INCLUDES/etc/zyvun/autostart.d/15-keymap.sh"

# ── First-boot setup service ────────────────────────────────
cat > "$INCLUDES/opt/zyvun/setup.sh" << 'X'; chmod +x "$INCLUDES/opt/zyvun/setup.sh"
#!/bin/sh
# zyvun first-boot setup: user, default shell, AUR tooling.
# Shell follows the edition: 2 -> dash, 4 -> fish, 1/3 -> zsh.
SHELL_BIN=/usr/bin/zsh
case "$(. /etc/os-release 2>/dev/null; echo "$VARIANT_ID")" in
    edition-2) SHELL_BIN=/bin/dash ;;
    edition-4) SHELL_BIN=/usr/bin/fish ;;
esac
if ! id zyvun >/dev/null 2>&1; then
    useradd -m -s "$SHELL_BIN" -G sudo,netdev,video zyvun
    echo "zyvun:zyvun" | chpasswd
fi
# Always sync /etc/skel into the user + root homes (zshrc, ...)
# in case the live overlay or a pre-existing home is missing them.
cp -r /etc/skel/. /home/zyvun/ 2>/dev/null || true
chown -R zyvun:zyvun /home/zyvun 2>/dev/null || true
cp -f /etc/skel/.zshrc /root/.zshrc 2>/dev/null || true
chsh -s "$SHELL_BIN" root 2>/dev/null || true
# A zsh history file with NUL bytes or megabyte-long lines (e.g. garbage
# from a serial-console session) makes zsh print "corrupt history file" on
# every shell start. Reset it defensively instead of leaving a broken state.
ZH=/home/zyvun/.zsh_history
if [ -f "$ZH" ] && [ -s "$ZH" ]; then
    if od -An -t x1 "$ZH" 2>/dev/null | grep -q ' 00' || awk 'length($0)>1048576{exit 1}' "$ZH"; then
        awk 'length($0)<=1048576' "$ZH" > "$ZH.tmp" 2>/dev/null
        tr -d '\000' < "$ZH.tmp" > "$ZH" 2>/dev/null
        rm -f "$ZH.tmp"
        chown zyvun:zyvun "$ZH" 2>/dev/null || true
    fi
fi
# No extra Python deps are needed at first boot.
# AUR helpers (yay/paru) need the unversioned libalpm.so symlink — Debian
# only ships libalpm.so.15 — and an initialized pacman db directory.
ALPM=$(find /usr/lib -name 'libalpm.so.*' 2>/dev/null | head -1)
if [ -n "$ALPM" ] && [ ! -e "${ALPM%.so.*}.so" ] && [ ! -e /usr/lib/x86_64-linux-gnu/libalpm.so ]; then
    ln -sf "$ALPM" /usr/lib/x86_64-linux-gnu/libalpm.so
fi
mkdir -p /var/lib/pacman/local /var/lib/pacman/sync
[ -f /var/lib/pacman/local/ALPM_DB_VERSION ] || echo 9 > /var/lib/pacman/local/ALPM_DB_VERSION
# AUR: if mist isn't installed yet, prefer the vendored trixie build
# (vendor/mist/mist) so AUR tooling works even when the makedeb repo is
# down; the repo install is only an upgrade path.
if ! command -v mist >/dev/null 2>&1; then
    if [ -f /opt/zyvun/vendor/mist/mist ]; then
        cp -f /opt/zyvun/vendor/mist/mist /usr/local/bin/mist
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
systemctl disable zyvun-setup.service 2>/dev/null || true
X

# Systemd service
mkdir -p "$INCLUDES/etc/systemd/system/multi-user.target.wants"
cat > "$INCLUDES/etc/systemd/system/zyvun-setup.service" << 'X'
[Unit]
Description=zyvun first boot setup
After=network.target
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/opt/zyvun/setup.sh
[Install]
WantedBy=multi-user.target
X
ln -sf /etc/systemd/system/zyvun-setup.service "$INCLUDES/etc/systemd/system/multi-user.target.wants/zyvun-setup.service"

# Hostname + hosts (no live-config: we set both ourselves)
echo "zyvun" > "$INCLUDES/etc/hostname"
cat > "$INCLUDES/etc/hosts" << 'X'
127.0.0.1	localhost
127.0.1.1	zyvun

# The following lines are desirable for IPv6 capable hosts
::1		localhost ip6-localhost ip6-loopback
ff02::1		ip6-allnodes
ff02::2		ip6-allrouters
X

# ── Hooks ───────────────────────────────────────────────
mkdir -p config/hooks/normal
cat > config/hooks/normal/9999-zyvun-customize.hook.chroot << 'HOOK'
#!/bin/bash
echo "⚡ Customizing zyvun OS..."

# ── Console keymap: make console-setup own it ─────────────
# On Debian, the *console* keymap is derived from /etc/default/keyboard via
# console-setup (setupcon/ckbcomp), NOT from /etc/vconsole.conf. Setting
# KEYMAP=et in vconsole.conf without the matching console-setup cache leaves
# loadkeys with no usable keymap -> every keypress spits <ffffffff> (dead
# keys / bad codepoints) and colored backgrounds. So: set the layout in
# /etc/default/keyboard and regenerate the cached keymap so keyboard-setup
# and console-setup load it at boot. vconsole.conf gets a real KEYMAP= too
# for systemd-vconsole-setup (harmless and correct if present).
echo "  [*] Setting console keymap (us at login, localized after login)..."
mkdir -p /etc/default
# The LOGIN console must be a predictable, dead-key-free layout (US/POSIX)
# so the password prompt can never be scrambled by a half-applied regional
# keymap. Users switch to their local layout after login via `zyvun-kb`.
# (A regional keymap at the login prompt is a classic "password should work
# but comes back wrong" trap — e.g. AltGr dead keys and shifted symbols
# landing differently than expected.)
cat > /etc/default/keyboard << 'KB'
XKBMODEL="pc105"
XKBLAYOUT="us"
XKBVARIANT=""
XKBOPTIONS=""
BACKSPACE="guess"
KB
# Regenerate the console keymap cache from the XKB layout above.
if command -v setupcon >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive setupcon --force --save 2>/dev/null || true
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
VENDOR_DEB=$(find /opt/zyvun/vendor/makedeb -name '*.deb' 2>/dev/null | head -1)
if [ -n "$VENDOR_DEB" ] && ! command -v makedeb >/dev/null 2>&1; then
    # --force-overwrite: Debian's makepkg (a pacman dep) also ships
    # /etc/makepkg.conf; makedeb's version is a compatible superset.
    DEBIAN_FRONTEND=noninteractive dpkg -i --force-overwrite "$VENDOR_DEB" 2>/dev/null || true
    DEBIAN_FRONTEND=noninteractive apt-get install -y -f -qq 2>/dev/null || true
fi
# The vendored .deb is a bullseye build whose makedeb-rs links
# libapt-pkg.so.6.0 — trixie ships .7.0. Replace it with a binary built
# from source against trixie's apt (vendor/makedeb/makedeb-rs).
VENDOR_RS=/opt/zyvun/vendor/makedeb/makedeb-rs
if [ -f "$VENDOR_RS" ] && [ -f /usr/share/makedeb/makedeb-rs ]; then
    cp -f "$VENDOR_RS" /usr/share/makedeb/makedeb-rs
    chmod +x /usr/share/makedeb/makedeb-rs
    echo "  [✓] makedeb-rs replaced with trixie build"
fi
# Install the vendored mist binary (built from source against trixie's apt
# so it links libapt-pkg.so.7.0). The repo install below is only an upgrade
# path for when proget.makedeb.org is online.
if ! command -v mist >/dev/null 2>&1 && [ -f /opt/zyvun/vendor/mist/mist ]; then
    cp -f /opt/zyvun/vendor/mist/mist /usr/local/bin/mist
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
# NOTE: apt-daily.timer / apt-daily-upgrade.timer are KEPT enabled — zyvun
# OS updates through apt, so background update checks are desired.
for unit in systemd-networkd-wait-online.service \
            NetworkManager-wait-online.service \
            ModemManager.service \
            man-db.timer fstrim.timer \
            cron.service \
            wpa_supplicant.service \
            e2scrub_all.timer e2scrub_reap.service \
            systemd-tmpfiles-clean.timer; do
    ln -sf /dev/null "/etc/systemd/system/$unit"
done
# Raise systemd's default timeout (older/slow disks) and keep quiet boot.
mkdir -p /etc/systemd/system.conf.d
printf '[Manager]\nDefaultTimeoutStartSec=45s\nDefaultTimeoutStopSec=20s\n' > /etc/systemd/system.conf.d/zyvun.conf

# Cap journald's RAM usage (live sessions run journald in tmpfs).
mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nRuntimeMaxUse=16M\nRuntimeMaxFileSize=8M\nSystemMaxUse=64M\n' > /etc/systemd/journald.conf.d/zyvun.conf

# Keep all six virtual terminals (getty is ~3MB each, but users expect
# Ctrl+Alt+F1..F6 to work — an earlier 2-getty experiment was reverted).
mkdir -p /etc/systemd/logind.conf.d
printf '[Login]\nNAutoVTs=6\n' > /etc/systemd/logind.conf.d/zyvun.conf

# ── Networking: systemd-networkd + resolved (no NM/dbus bloat) ──
echo "  [*] Enabling systemd-networkd + resolved..."
# live-config is gone, so purge it (and the dbus daemon family it dragged
# in) and replace the system bus with the lighter/faster dbus-broker.
# Order matters a lot here:
#  - installing dbus-broker first keeps systemd-resolved's dependency graph
#    satisfiable, but the purge still removes both (dbus-broker depends on
#    dbus-system-bus-common, resolved on a system bus), so both are
#    reinstalled afterwards with no recommends (that would pull dbus back).
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq dbus-broker 2>/dev/null || true
DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq \
    live-config live-config-systemd live-config-doc \
    dbus dbus-bin dbus-daemon dbus-session-bus-common dbus-system-bus-common \
    2>/dev/null || true
apt-get autoremove -y -qq 2>/dev/null || true
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    dbus-broker systemd-resolved 2>/dev/null || true
# The dbus purge above also removed the driver-group packages that hard-
# depend on dbus (bluez, wireplumber, pipewire-pulse). Reinstall them so the
# installer's offline driver selection actually has them to keep. bluez pulls
# the `dbus` package back as a dependency — that's fine: the dbus.service
# symlink below still points at dbus-broker, so the heavyweight dbus-daemon
# never runs (binaries on disk only, zero RAM cost).
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    bluez wireplumber pipewire pipewire-pulse alsa-utils polkitd pkexec 2>/dev/null || true
apt-mark manual bluez wireplumber pipewire pipewire-pulse alsa-utils polkitd pkexec 2>/dev/null || true
# The purge dropped polkit's enable symlink and trixie's polkit.service has
# no [Install] section (it is D-Bus activated), so `systemctl enable` is a
# no-op — create the wants symlink directly so it is running at boot.
ln -sf /lib/systemd/system/polkit.service \
       /etc/systemd/system/multi-user.target.wants/polkit.service

# ── Console keymap/font data must survive autoremove ────────
# `kbd` (the kernel keymap files in /usr/share/keymaps/i386) and console-setup
# fonts are sometimes marked auto and stripped by the autoremove above, which
# leaves KEYMAP=et in /etc/vconsole.conf pointing at data that no longer
# exists — the kernel then falls back to a broken default keymap and every
# keypress prints <ffffffff> or colored garbage. Reinstall them explicitly
# and mark them manually-installed so a later autoremove won't take them.
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    kbd console-setup console-setup-linux keyboard-configuration 2>/dev/null || true
apt-mark manual kbd console-setup console-setup-linux keyboard-configuration 2>/dev/null || true
# Keep a real KEYMAP= in /etc/vconsole.conf too (harmless; systemd-vconsole-
# setup loads it where present, and keyboard-setup uses the console-setup cache).
if [ -L /etc/vconsole.conf ]; then
    rm -f /etc/vconsole.conf
fi
printf 'KEYMAP=us\nFONT=Uni2-Terminus16\n' > /etc/vconsole.conf
# Also stop Debian's tmpfiles rule (usr/lib/tmpfiles.d/debian.conf) from
# re-symlinking /etc/vconsole.conf to /etc/default/keyboard at boot; an
# /etc/tmpfiles.d file with the SAME name shadows it entirely.
mkdir -p /etc/tmpfiles.d
cat > /etc/tmpfiles.d/debian.conf << 'TC'
# zyvun: shadows Debian's debian.conf — keeps the console keymap instead
# of re-symlinking /etc/vconsole.conf to /etc/default/keyboard.
L /run/shm - - - - /dev/shm
d /run/sendsigs.omit.d 0755 root root -
d /run/lock 1777 root root -
L+ /etc/mtab - - - - ../proc/self/mounts
L+ /etc/default/locale - - - - ../locale.conf
f /etc/vconsole.conf 0644 root root - KEYMAP=us\nFONT=Uni2-Terminus16\n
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
# zyvun OS boots to a console TTY only; purge any display manager that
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
ln -sf /run/systemd/resolve/stub-resolv.conf /etc/resolv.conf

# ── Ensure resolv.conf at boot ─────────────────────────────
# live-build empties /etc/resolv.conf after the chroot hooks, so the
# symlink above does not survive into the image. Recreate it at boot
# (before resolved/networkd come up) so tools that read resolv.conf
# directly see the stub. libnss-resolve already handles most lookups.
mkdir -p /etc/systemd/system/sysinit.target.wants
cat > /etc/systemd/system/zyvun-resolvconf.service << 'SVC'
[Unit]
Description=Link /etc/resolv.conf to systemd-resolved stub
DefaultDependencies=no
After=systemd-tmpfiles-setup.service
Before=systemd-resolved.service network.target

[Service]
Type=oneshot
ExecStart=/bin/sh -c 'rm -f /etc/resolv.conf && ln -s /run/systemd/resolve/stub-resolv.conf /etc/resolv.conf'
RemainAfterExit=yes

[Install]
WantedBy=sysinit.target
SVC
ln -sf /etc/systemd/system/zyvun-resolvconf.service /etc/systemd/system/sysinit.target.wants/zyvun-resolvconf.service

# ── NO autologin ──────────────────────────────────────────
# live-config ships a systemd generator that auto-logs the live user in on
# tty1-6. zyvun OS is a server distro — always ask for credentials.
echo "  [*] Removing live-config tty autologin generator..."
rm -f /lib/systemd/system-generators/live-config-getty-generator

# ── Serial console: use the same TERM as the VGA console ──
# serial-getty@.service defaults to TERM=vt220, which makes zsh's prompt
# rendering unreliable (glitched prompts / wedged line editor on some
# clients). TERM=linux gives the plain ASCII prompt everywhere.
mkdir -p /etc/systemd/system/serial-getty@.service.d
printf '[Service]\nEnvironment=TERM=linux\n' > /etc/systemd/system/serial-getty@.service.d/term.conf

# ── tty1: reliable plain-console login ──────────────────
# tty1 always logs in via the plain Linux console. fbterm's keyboard input
# is broken on modern kernels (keystrokes scramble into wrong Unicode), so
# it must never sit in front of the login prompt. The console runs in UTF-8
# mode with a Unicode-capable font so the zyvun logo renders correctly.
echo "  [*] tty1 -> plain console (UTF-8, unicode font, cursor on)..."
cat > /usr/local/bin/zyvun-getty << 'GTY'
#!/bin/sh
# zyvun tty1 launcher: plain agetty. A login prompt must ALWAYS work,
# so no fancy framebuffer terminal sits in front of it. (fbterm input is
# broken on modern kernels — use the plain console instead.)
TTY="${1:-tty1}"
# Cursor: show it and blink it (\e[?25h = show, \e[?12h = blink). gpm
# draws its own mouse pointer on top of the console.
printf '\033[?25;12h' > "/dev/$TTY" 2>/dev/null || true
exec /sbin/agetty --noclear --login-program /bin/login "$TTY" 115200 linux
GTY
chmod +x /usr/local/bin/zyvun-getty
# Legacy name from the promptli era (kept as a symlink for old scripts).
ln -sf zyvun-getty /usr/local/bin/promptli-getty
mkdir -p /etc/systemd/system/getty@tty1.service.d
cat > /etc/systemd/system/getty@tty1.service.d/zyvun-getty.conf << 'DROP'
[Service]
ExecStart=
ExecStart=-/usr/local/bin/zyvun-getty %I
DROP

# ── Console mouse (gpm) + cursor blink ──
# gpm gives the plain console a mouse pointer, drag-select and middle-click
# paste on every VT. The service is the classic sysv one (enabled here).
echo "  [*] Enabling console mouse (gpm) + cursor blink..."
if command -v gpm >/dev/null 2>&1; then
    cat > /etc/default/gpm << 'GPMDEF'
# zyvun OS: console mouse daemon, enabled on every VT.
ENABLED=true
GPMDEF
    cat > /etc/gpm.conf << 'GPMCONF'
# zyvun OS console mouse. /dev/input/mice is built into the zyvun
# kernel (CONFIG_INPUT_MOUSEDEV=y), so PS/2 and USB mice both work.
device=/dev/input/mice
type=autops2
responsiveness=15
repeat_type=ms3
GPMCONF
    systemctl enable gpm 2>/dev/null || \
        ln -sf /etc/init.d/gpm /etc/systemd/system/multi-user.target.wants/gpm.service
else
    echo "  [!] gpm not available — console mouse skipped"
fi
# fbcon cursor blink (soft cursor on the framebuffer console); the getty
# wrapper also turns the cursor on per-VT.
cat > /etc/systemd/system/zyvun-cursor.service << 'SVC'
[Unit]
Description=zyvun console cursor blink
After=systemd-vconsole-setup.service
[Service]
Type=oneshot
ExecStart=/bin/sh -c 'echo 1 > /sys/class/graphics/fbcon/cursor_blink 2>/dev/null || true'
[Install]
WantedBy=multi-user.target
SVC
ln -sf /etc/systemd/system/zyvun-cursor.service \
       /etc/systemd/system/multi-user.target.wants/zyvun-cursor.service

# ── Default user: created at build time (not first boot) ──
echo "  [*] Creating default user 'zyvun'..."
if ! id zyvun >/dev/null 2>&1; then
    useradd -m -s "$DEFAULT_SHELL" -G sudo,netdev,video zyvun
    echo 'zyvun:zyvun' | chpasswd
    cp -r /etc/skel/. /home/zyvun/ 2>/dev/null || true
    chown -R zyvun:zyvun /home/zyvun
fi
chsh -s "$DEFAULT_SHELL" root 2>/dev/null || true

# ── Optional custom kernel (opt-in via PROMPTLI_KERNEL_DEB) ──
# Installed last: keep initramfs-tools, install the custom kernel, then drop
# Debian's linux-image so the ISO ships exactly one kernel.
if [ -f /opt/zyvun/vendor/zyvun-kernel.deb ]; then
    echo "  [*] Installing custom zyvun performance kernel..."
    apt-mark manual initramfs-tools 2>/dev/null || true
    DEBIAN_FRONTEND=noninteractive dpkg -i /opt/zyvun/vendor/zyvun-kernel.deb \
        || DEBIAN_FRONTEND=noninteractive apt-get install -y -f -qq 2>/dev/null || true
    if ls /boot/vmlinuz-*-zyvun* >/dev/null 2>&1; then
        echo "  [✓] Custom kernel installed: $(ls /boot/vmlinuz-*-zyvun* | head -1)"
        # Drop every non-zyvun kernel image so the ISO ships exactly one.
        DEBIAN_KERNELS=$(dpkg -l 'linux-image-*' 2>/dev/null | awk '/^ii/{print $2}' | grep -v 'zyvun' | grep -v '^linux-image-amd64$' || true)
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -qq linux-image-amd64 $DEBIAN_KERNELS 2>/dev/null || true
        apt-get autoremove -y -qq 2>/dev/null || true
        apt-mark manual initramfs-tools 2>/dev/null || true
        update-initramfs -c -k "$(ls /lib/modules | grep zyvun | head -1)" >/dev/null 2>&1 || true
    else
        echo "  [!] Custom kernel did not install — keeping Debian's kernel"
    fi
    rm -f /opt/zyvun/vendor/zyvun-kernel.deb
fi

# ── Permissions ─────────────────────────────────────────
echo "  [*] Fixing permissions..."
chown -R root:root /opt/zyvun
chmod +x /usr/local/bin/zyvun /usr/local/bin/locakhost
chmod +x /usr/local/bin/pacman /usr/local/bin/zyvun-term
chmod +x /usr/local/bin/zyvun-kb
chmod +x /usr/local/bin/zyvun-fast /usr/local/bin/zyvun-norm
chmod +x /opt/zyvun/setup.sh

# ── GRUB menu branding ──────────────────────────────────
# 10_linux appends " GNU/Linux" to any distributor that doesn't already
# end in it. Drop the suffix so installed systems show
# "zyvun OS, with Linux <version>" instead of
# "zyvun OS GNU/Linux, with ..." / Debian's default text.
echo "  [*] Branding GRUB menu entries (10_linux)..."
if [ -f /etc/grub.d/10_linux ]; then
    sed -i 's|OS="${GRUB_DISTRIBUTOR} GNU/Linux"|OS="${GRUB_DISTRIBUTOR}"|' /etc/grub.d/10_linux
    sed -i -E 's|^GRUB_DISTRIBUTOR=.*|GRUB_DISTRIBUTOR="zyvun OS"|' /etc/default/grub 2>/dev/null || \
        echo 'GRUB_DISTRIBUTOR="zyvun OS"' >> /etc/default/grub
fi
echo "✅ Done."
HOOK

# ── Edition-specific chroot config (appended with expansion) ──
cat >> config/hooks/normal/9999-zyvun-customize.hook.chroot << EOF

# The quoted part of this hook cannot see \$DEFAULT_SHELL — set the user/root
# shell here from the expanded value (per edition).
DEFAULT_SHELL="$DEFAULT_SHELL"
grep -qx "\$DEFAULT_SHELL" /etc/shells || echo "\$DEFAULT_SHELL" >> /etc/shells
usermod -s "\$DEFAULT_SHELL" zyvun 2>/dev/null || true
chsh -s "\$DEFAULT_SHELL" root 2>/dev/null || true

# Edition 4 (Fast): fast boot profile — short systemd timeouts.
# fish stays the shell; zyvun-fast is NOT pre-applied (it would replace
# fish with bash). Nothing is masked: bluez ships in this edition and only
# starts on demand anyway, so masking would break bluetooth for no boot gain.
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
fi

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
    # The image ships a machine-id, so the keygen unit's
    # ConditionFirstBoot never fires (live OR installed) — generate the
    # host keys NOW so sshd works on the live ISO out of the box.
    ssh-keygen -A 2>/dev/null || true
    # dash is the user shell — make sure chsh accepts it.
    grep -qx /bin/dash /etc/shells || echo /bin/dash >> /etc/shells
    echo "[✓] Edition 2 sshd enabled"
fi
EOF
chmod +x config/hooks/normal/9999-zyvun-customize.hook.chroot

# ── Fix GRUB kernel path for non-Debian kernel names ────────
# live-build computes the GRUB kernel path as
#   DEFAULT_KERNEL="$(basename chroot/boot/vmlinuz-*${DEFAULT_FLAVOUR})"
# with flavour "amd64". A custom kernel whose release does not end in
# "-amd64" (e.g. 6.12.115-zyvun) leaves the glob LITERAL, producing
#   linux /live/vmlinuz-*amd64
# in /boot/grub/grub.cfg — GRUB does not expand globs, so UEFI boots fail with
# "file ... not found" / "you need to boot the kernel first". BIOS (isolinux)
# uses the generic /live/vmlinuz and is unaffected.
#
# This binary hook runs AFTER the boot configs are generated (live-build order:
# binary_grub_cfg -> binary_syslinux -> binary_hooks -> binary_iso) and
# rewrites them to the real file names found in the ISO staging tree.
cat > config/hooks/normal/9998-zyvun-bootcfg.binary << 'X'; chmod +x config/hooks/normal/9998-zyvun-bootcfg.binary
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

# ── Legacy promptli-* command names (compat symlinks) ──────
# zyvun OS renamed every promptli-* tool to zyvun-*. Machines that update
# from a promptli release still have scripts, autostart entries and muscle
# memory on the old names — keep them working as symlinks to the new ones.
# Runs here (not earlier) so every zyvun-* tool already exists in INCLUDES.
for pair in \
    "zyvun-install:promptli-install" \
    "zyvun-update:promptli-update" \
    "zyvun-v:promptli-v" \
    "zyvun-term:promptli-term" \
    "zyvun-kb:promptli-kb" \
    "zyvun-fast:promptli-fast" \
    "zyvun-norm:promptli-norm" \
    "zyvun-getty:promptli-getty" \
    "zyvun-os-release-restore:promptli-os-release-restore" \
    "zyvun:promptli"; do
    new="${pair%%:*}"; old="${pair##*:}"
    [ -e "$INCLUDES/usr/local/bin/$new" ] || continue
    ln -sf "$new" "$INCLUDES/usr/local/bin/$old"
    echo "[✓] Legacy alias: $old -> $new"
done

lb build 2>&1 | tee "$BUILD_DIR/build.log"

# Copy output
mkdir -p "$OUTPUT_DIR"
ISO_OUTPUT=$(find . -maxdepth 2 -name '*.iso' -print -quit)
if [ -n "$ISO_OUTPUT" ]; then
    cp "$ISO_OUTPUT" "$OUTPUT_DIR/$ISO_NAME.iso"
else
    echo "WARNING: no ISO found in build tree."
fi

# ── Update payload ──────────────────────────────────────
# The self-updater (zyvun-update --apply) downloads this SMALL tarball
# instead of the full ~1.2 GB ISO. It contains only the zyvun-owned paths
# (config, /usr/local/bin scripts, makedeb/mist, oh-my-zsh, os-release) plus —
# only when this release ships a kernel — /boot and /lib/modules. This turns
# an 18-minute release update into seconds on normal connections.
UPDATE_NAME="zyvun-update-${VERSION}-amd64.tar.zst"
UPDATE_PATH="$OUTPUT_DIR/$UPDATE_NAME"
UPDATE_SHA=""
UPDATE_SIZE=0
# Payload paths are edition-aware: tar fails on paths that don't exist in
# the chroot, and editions 2/4 deliberately omit zsh/locakhost/starship.
UPDATE_PATHS="opt/zyvun etc/zyvun/autostart.d \
  etc/profile.d/zyvun-version.sh etc/profile.d/zyvun-path.sh etc/os-release \
  etc/zyvun/zyvun-os-release etc/apt/apt.conf.d/99zyvun-os-release \
  etc/issue etc/motd \
  usr/local/bin/pacman usr/local/bin/zyvun usr/local/bin/zyvun-term \
  usr/local/bin/zyvun-kb usr/local/bin/zyvun-fast usr/local/bin/zyvun-norm \
  usr/local/bin/zyvun-install usr/local/bin/zyvun-update usr/local/bin/zyvun-getty \
  usr/local/bin/zyvun-v usr/local/bin/zyvun-os-release-restore \
  usr/lib/systemd/system/zyvun-os-release.service \
  etc/systemd/system/multi-user.target.wants/zyvun-os-release.service \
  usr/local/bin/promptli usr/local/bin/promptli-term \
  usr/local/bin/promptli-kb usr/local/bin/promptli-fast usr/local/bin/promptli-norm \
  usr/local/bin/promptli-install usr/local/bin/promptli-update usr/local/bin/promptli-getty \
  usr/local/bin/promptli-v usr/local/bin/promptli-os-release-restore \
  usr/local/bin/mist usr/local/bin/pkx \
  usr/share/makedeb/makedeb-rs"
case "$EDITION" in
    1|3)
        UPDATE_PATHS="$UPDATE_PATHS etc/fastfetch etc/skel etc/zsh \
          usr/local/bin/locakhost usr/local/bin/starship usr/share/oh-my-zsh"
        ;;
    4)
        UPDATE_PATHS="$UPDATE_PATHS etc/fastfetch etc/skel etc/fish"
        ;;
esac
# Kernel paths only ship in the payload when the bundled kernel ACTUALLY
# changed vs the last published release (compared via the served manifest's
# kernel_release). Unchanged kernels keep the payload tiny — a release that
# only touches the zyvun layer updates in seconds. When the comparison
# is inconclusive (no previous manifest / no field), ship the kernel paths
# — never shrink the payload on a guess.
KERNEL_IN_PAYLOAD="$PROMPTLI_KERNEL_SHIPPED"
KERNEL_RELEASE=""
if [ "$PROMPTLI_KERNEL_SHIPPED" = 1 ]; then
    # The bundled kernel deb keeps its historical release name (7.3.5-promptli.2) —
    # match either the old or the new LOCALVERSION.
    KERNEL_RELEASE=$(ls "$BUILD_DIR/chroot/lib/modules" 2>/dev/null | grep -E 'zyvun|promptli' | head -1 || true)
    # Compare against the same edition's previous manifest: machines on
    # edition 2/3/4 update from latest-2.json / latest-3.json / latest-4.json,
    # so the kernel-in-payload decision must use that edition's own history.
    if [ "$EDITION" != 1 ]; then
        PREV_MANIFEST="${PROMPTLI_PREV_MANIFEST:-/home/ufi/promptlix/PromptLi_os/output/latest-${EDITION}.json}"
    else
        PREV_MANIFEST="${PROMPTLI_PREV_MANIFEST:-/home/ufi/promptlix/PromptLi_os/output/latest.json}"
    fi
    if [ -f "$PREV_MANIFEST" ] && [ -n "$KERNEL_RELEASE" ]; then
        PREV_KREL=$(python3 -c "import json,sys; m=json.load(open('$PREV_MANIFEST')); print(m.get('kernel_release') or '')" 2>/dev/null || true)
        if [ -n "$PREV_KREL" ] && [ "$PREV_KREL" = "$KERNEL_RELEASE" ]; then
            KERNEL_IN_PAYLOAD=0
            echo "[i] kernel $KERNEL_RELEASE unchanged since last release — payload excludes /boot + /lib/modules"
        fi
    fi
fi
if [ "$KERNEL_IN_PAYLOAD" = 1 ]; then
    UPDATE_PATHS="$UPDATE_PATHS boot lib/modules"
fi
# One-shot GRUB rebrand hook, shipped ONLY in the update payload.
# Existing machines run an older zyvun-update binary that only
# regenerates grub.cfg when the kernel changes — but it ALWAYS rebuilds
# the initramfs, and mkinitramfs executes /etc/initramfs-tools/hooks/*.
# This hook therefore rebrands the installed GRUB menu on the FIRST
# 1.33.3 update and removes itself. Written into the chroot just for the
# payload tar below (the live ISO is already built and stays clean).
mkdir -p "$BUILD_DIR/chroot/etc/initramfs-tools/hooks"
cat > "$BUILD_DIR/chroot/etc/initramfs-tools/hooks/zz-grub-rebrand" << 'X'
#!/bin/sh
# One-shot: set GRUB_DISTRIBUTOR=zyvun OS, drop the " GNU/Linux"
# suffix 10_linux appends, regenerate grub.cfg, then remove this hook.
GRUBF=/etc/default/grub
if grep -q '^GRUB_DISTRIBUTOR=' "$GRUBF" 2>/dev/null; then
    sed -i -E 's|^GRUB_DISTRIBUTOR=.*|GRUB_DISTRIBUTOR="zyvun OS"|' "$GRUBF"
else
    echo 'GRUB_DISTRIBUTOR="zyvun OS"' >> "$GRUBF"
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
    # Belt-and-braces: every legacy promptli-* symlink must exist before the
    # tar below (a missing one would abort the payload — a shipped bug once).
    for pair in \
        "zyvun-install:promptli-install" \
        "zyvun-update:promptli-update" \
        "zyvun-v:promptli-v" \
        "zyvun-term:promptli-term" \
        "zyvun-kb:promptli-kb" \
        "zyvun-fast:promptli-fast" \
        "zyvun-norm:promptli-norm" \
        "zyvun-getty:promptli-getty" \
        "zyvun-os-release-restore:promptli-os-release-restore" \
        "zyvun:promptli"; do
        new="${pair%%:*}"; old="${pair##*:}"
        [ -e "$BUILD_DIR/chroot/usr/local/bin/$new" ] || continue
        ln -sf "$new" "$BUILD_DIR/chroot/usr/local/bin/$old"
    done
    echo "[*] Building update payload $UPDATE_NAME ..."
    # shellcheck disable=SC2086
    tar --zstd -cf "$UPDATE_PATH" -C "$BUILD_DIR/chroot" $UPDATE_PATHS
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
    ISO_SHA=$(sha256sum "$ISO_PATH" | cut -d' ' -f1)
    ISO_SIZE=$(stat -c %s "$ISO_PATH")
    ISO_DATE=$(date -u +%Y-%m-%d)
    cat > "$OUTPUT_DIR/latest.json" << JSON
{
  "name": "zyvun OS",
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
    "pkx 0.2.0 — pacman-style flags: -S/-i install, -Sy/-iy refresh+install, -Syu/-iyu full update, -Ss/-Qs/-Si/-Qi/-R/-Rns/-Qm/-U/-V (--help lists everything)",
    "pkx is now FORCED on every system: every update payload ships it and the updater verifies it exists after applying",
    "zyvun-v — one command that prints every zyvun component and its version (OS, edition, kernel, pkx, pacman, installer, duxdm, shell)",
    "os-release branding guard: Debian's base-files can no longer silently rebrand the system — an apt hook + boot service restore the zyvun identity (fastfetch always shows zyvun OS)",
    "Four editions: 1.x Fun (zsh + beta kernel), 2.x Server (dash + sshd), 3.x Stable, 4.x Fast (fish + fast boot)",
    "Installer --ssh flag: ends up with a reachable box (enabled by default on the Server edition)",
    "Bare-minimum core, always installed: initramfs-tools + busybox, kmod, e2fsprogs, pciutils/usbutils, firmware-linux-free, and Intel/AMD CPU microcode",
    "TINY updates between kernel releases: the payload skips /boot + /lib/modules when the kernel hasn't changed",
    "FAST UPDATES: zyvun-update downloads a small update payload (tar.zst) instead of the full ISO",
    "Kernel 7.3.5 at -march=x86-64 (baseline): runs on EVERY 64-bit x86 CPU",
    "AUR installs retry git clones 3x with backoff — survives AUR rate-limiting (HTTP 429)",
    "Minimal, bloat-free base — no window manager, no desktop environment",
    "pacman works: Debian packages via apt, AUR packages built with makedeb; yay/paru work natively",
    "Plain Linux console with a Unicode font (zyvun-term enhances it)",
    "Custom fastfetch identity with the zyvun OS logo",
    "Rust TUI installer (zyvun-install); updates via pkx update / pacman -Syu",
    "zyvun-fast / zyvun-norm — stripped server build vs full build (fastfetch shows the mode)",
    "EFI installs boot on any firmware, even with empty NVRAM (removable GRUB fallback)",
    "Fast, quiet boot with low idle RAM (capped journald)",
    "locakHost local web server"
  ],
  "default_credentials": {
    "user": "zyvun",
    "password": "zyvun"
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
OUT_OWNER="${SUDO_USER:-$(logname 2>/dev/null || echo root)}"
chown "$OUT_OWNER":"$(id -gn "$OUT_OWNER" 2>/dev/null || echo root)" "$OUTPUT_DIR" "$OUTPUT_DIR/$ISO_NAME.iso" "$OUTPUT_DIR/latest.json" "$UPDATE_PATH" 2>/dev/null || true

echo ""
echo "================================================"
echo "  ✅ zyvun OS built successfully!"
echo "  📀 $OUTPUT_DIR/$ISO_NAME.iso"
echo "  📏 $(du -h "$OUTPUT_DIR/$ISO_NAME.iso" | cut -f1)"
echo "================================================"
