#!/bin/sh
# edition-pkg-test.sh <iso> <workdir>
#
# Extracts an ISO's rootfs and runs the package matrix inside it with
# safe-chroot.sh (no host /dev bind mounts). Prints the report and removes
# the working dir afterwards.
#
# Usage: sudo sh edition-pkg-test.sh /path/zyvon-os-X.iso /var/tmp/edtest
set -eu
ISO="$1"
WORK="$2"
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(dirname "$HERE")

[ -f "$ISO" ] || { echo "no iso: $ISO" >&2; exit 2; }
rm -rf --one-file-system "$WORK" 2>/dev/null || true
mkdir -p "$WORK/root" "$WORK/mnt"

# If anything below fails, never leave the ISO loop-mounted.
trap 'umount "$WORK/mnt" 2>/dev/null || true' EXIT
echo "[*] mounting ISO"
mount -o loop,ro "$ISO" "$WORK/mnt"
echo "[*] extracting rootfs (this takes a minute)"
unsquashfs -q -d "$WORK/root" "$WORK/mnt/live/filesystem.squashfs"

echo "[*] installing the NEW pkx + pacman wrapper from the repo"
cp "$REPO/pkx/target/release/pkx" "$WORK/root/usr/local/bin/pkx"
cp "$REPO/tools/pacman-wrapper" "$WORK/root/usr/local/bin/pacman"
chmod 755 "$WORK/root/usr/local/bin/pkx" "$WORK/root/usr/local/bin/pacman"

echo "[*] blocking service starts inside the chroot"
mkdir -p "$WORK/root/usr/sbin"
cat > "$WORK/root/usr/sbin/policy-rc.d" <<'EOF'
#!/bin/sh
exit 101
EOF
chmod 755 "$WORK/root/usr/sbin/policy-rc.d"

umount "$WORK/mnt" 2>/dev/null || true

echo "[*] running the package matrix"
# A test-only sudo rule so yay can run as the normal user (removed with the root).
echo 'zyvon ALL=(ALL) NOPASSWD: ALL' > "$WORK/root/etc/sudoers.d/zz-pkgtest"
"$HERE/safe-chroot.sh" "$WORK/root" /bin/bash -c '
export DEBIAN_FRONTEND=noninteractive
ok() { echo "PASS $1"; }; bad() { echo "FAIL $1"; }
chk() { if eval "$2" >/dev/null 2>&1; then ok "$1"; else bad "$1"; fi; }
apt-get update -qq >/dev/null 2>&1
echo ===OS; head -3 /etc/os-release
echo ===USERS; grep -E "promptli|zyvun" /etc/passwd && bad legacy-users || ok no-legacy-users
echo ===BINS; for b in zyvon-install zyvon-update zyvon-v pkx pacman makepkg; do chk "bin-$b" "command -v $b"; done
pkx -V; pacman -V
echo ===INTEGRATION
chk alpm-local "test -d /var/lib/pacman/local/ALPM_DB_VERSION -o -f /var/lib/pacman/local/ALPM_DB_VERSION"
chk alpm-repo "test -s /var/lib/pacman/sync/zyvon-debian.db"
chk apt-hook "grep -q zyvon-alpm-repo /etc/apt/apt.conf.d/99zyvon-alpm"
chk makepkg-git-fix "! grep -q -- \" ---mirror \" /usr/share/makepkg/source/git.sh"
echo ===APT; pkx install sl >/tmp/t.log 2>&1; chk apt-sl "command -v sl || test -x /usr/games/sl"
echo ===ARCHNAME; pacman -S --noconfirm python-requests >/tmp/t.log 2>&1; chk archname-map "dpkg -s python3-requests"
echo ===AUR-SIMPLE; pacman -S --noconfirm pfetch >/tmp/t.log 2>&1; chk aur-pfetch "command -v pfetch"
echo ===AUR-HEADERS; pacman -S --noconfirm peaclock >/tmp/t.log 2>&1; chk aur-cxx-headers "command -v peaclock" || tail -5 /tmp/t.log
echo ===AUR-VCS; pacman -S --noconfirm cmatrix-git >/tmp/t.log 2>&1; chk aur-git-ncursesw "command -v cmatrix" || tail -5 /tmp/t.log
echo ===AUR-DEPCHAIN; pacman -S --noconfirm huetui >/tmp/t.log 2>&1; chk aur-dep-chain "command -v huetui && python3 -c \"import py_cui\""
echo ===YAY; pacman -S --noconfirm yay >/tmp/t.log 2>&1; chk yay-install "command -v yay"
su - zyvon -c "yay -S --noconfirm --answerdiff None --answerclean None sysz" >/tmp/t.log 2>&1; chk yay-user-debian-dep "command -v sysz && command -v fzf" || tail -8 /tmp/t.log
echo ===UPGRADE
sed -i "s/^pkgver = .*/pkgver = 0.1-1/" /var/lib/zyvon/aur-meta/pfetch.PKGINFO
chk qua-detects "pacman -Qua | grep -q pfetch"
pacman -Sua --noconfirm >/tmp/t.log 2>&1; chk sua-upgrades "! pacman -Qua | grep -q pfetch"
echo ===QUERY; pacman -Qm; chk search-aur "pacman -Ss pfetch | grep -q aur/pfetch"
echo ===DEBGET; pkx install beszel-agent >/tmp/t.log 2>&1; chk debget "command -v beszel-agent"
echo ===FLAGS; chk ql "pacman -Ql bash | head -1"; chk qe "pacman -Qe | head -1"; pacman -T git; chk T "pacman -T git"; chk policy "pkx policy apt"
echo ===PKX-APT-OPTS
pkx -y --no-install-recommends install cowsay >/tmp/t.log 2>&1; chk pkx-opts-before-verb "dpkg -s cowsay"
pkx install -o Acquire::Retries=2 --no-install-recommends fortune-mod >/tmp/t.log 2>&1; chk pkx-value-opt "dpkg -s fortune-mod"
pkx install --reinstall cowsay >/tmp/t.log 2>&1; chk pkx-reinstall "grep -qi reinstall /tmp/t.log"
V=$(dpkg-query -W -f="\${Version}" cowsay); pkx install "cowsay=$V" >/tmp/t.log 2>&1; chk pkx-pinned-version "dpkg -s cowsay"
chk pkx-Sy-alone "pkx -Sy"
chk pkx-list-upgradable "pkx list --upgradable >/dev/null"
chk pkx-autoremove-flags "pkx autoremove --purge"
echo ===PKX-PACMAN-OPS
chk pkx-Qo "pkx -Qo /usr/games/cowsay | grep -q cowsay"
chk pkx-Ql "pkx -Ql cowsay | grep -q cowsay"
chk pkx-Qe "pkx -Qe | grep -q ."
chk pkx-Qua "pkx -Qua; test \$? -le 1"
pkx -Rns --noconfirm cowsay fortune-mod >/tmp/t.log 2>&1; chk pkx-R-pacman-flag "! dpkg -s cowsay >/dev/null 2>&1"
echo ===PKX-USER
chk pkx-user-update "su - zyvon -c \"pkx update\" </dev/null"
chk pkx-user-search "su - zyvon -c \"pkx search cowsay\" </dev/null | grep -q cowsay"
echo ===CONSOLE
chk no-stderr-filter "! grep -qs \"exec 2> >(\" /etc/zsh/zshrc /etc/skel/.zshrc /root/.zshrc /home/*/.zshrc"
chk gpm-installed "command -v gpm"
chk gpm-enabled "test -e /etc/systemd/system/multi-user.target.wants/gpm.service"
chk console-font "test -s /usr/share/consolefonts/zyvon16.psf.gz && grep -q ^FONT=zyvon16 /etc/vconsole.conf && grep -q zyvon16 /etc/default/console-setup"
chk console-quiet "grep -q \"^kernel.printk = 3\" /etc/sysctl.d/90-zyvon.conf"
echo ===SHELL
ED=$(sed -n "s/^VARIANT_ID=edition-//p" /etc/os-release)
chk no-zsh "! dpkg -s zsh >/dev/null 2>&1 && ! test -e /usr/share/oh-my-zsh && ! grep -q zsh /etc/passwd"
chk bashrc-syntax "bash -n /etc/zyvon/bashrc"
case "$ED" in 1|2|3)
  chk login-shell-bash "getent passwd zyvon | grep -q :/bin/bash\$"
  chk skel-bashrc "grep -q /etc/zyvon/bashrc /etc/skel/.bashrc"
  # best of 3: the first start also warms caches (zoxide init), and the matrix may run next to a build
  best=99999; for i in 1 2 3; do s=$(date +%s%N); su zyvon -c "bash -i -c exit" </dev/null >/dev/null 2>&1; e=$(date +%s%N); t=$(( (e-s)/1000000 )); [ $t -lt $best ] && best=$t; done
  echo "bash startup (best of 3, incl. su): ${best}ms"
  chk bash-fast "test $best -lt 150" ;;
esac
echo ===MOUSE
chk console-font-32 "test -s /usr/share/consolefonts/zyvon32.psf.gz && test -x /usr/local/bin/zyvon-console-font"
chk console-font-unit "test -e /etc/systemd/system/multi-user.target.wants/zyvon-console-font.service"
chk zyvon-mouse "sh -n /usr/local/bin/zyvon-mouse"
echo ===ZYVON
chk no-legacy-cmds "! ls /usr/local/bin /usr/local/sbin | grep -qE \"^(promptli|zyvun)\""
chk no-legacy-files "! find /etc /opt /usr/local /usr/lib/systemd -xdev \( -name \"*promptli*\" -o -name \"*zyvun*\" \) | grep -q ."
chk migrate-syntax "sh -n /usr/local/sbin/zyvon-migrate && test -e /etc/systemd/system/multi-user.target.wants/zyvon-migrate.service"
chk os-release-id "grep -qx ID=zyvon /etc/os-release && grep -q ^VENDOR_NAME= /etc/os-release"
chk lsb-release "grep -qx DISTRIB_ID=zyvon /etc/lsb-release"
chk dpkg-vendor "test \"\$(dpkg-vendor --query Vendor)\" = zyvon && dpkg-vendor --derives-from Debian"
chk logo-files "test -s /usr/share/zyvon/logo.txt && test -s /usr/share/pixmaps/zyvon.svg"
chk zyvon-fetch "zyvon-fetch >/tmp/zf 2>&1; grep -q \"> zyvon OS [0-9]\" /tmp/zf && [ \$(grep -c █ /tmp/zf) -ge 10 ] && ! grep -qi awk: /tmp/zf"
case "$ED" in 1|3|4) chk fastfetch-logo "fastfetch --pipe -c /etc/fastfetch/config.jsonc >/dev/null && grep -q /usr/share/zyvon/logo.txt /etc/skel/.config/fastfetch/config.jsonc" ;; esac
[ "$ED" = 4 ] && chk fish-prompt-width "fish -n /etc/fish/conf.d/zyvon.fish && ! fish -c \"functions fish_prompt\" | grep -q d70a53 && fish -c \"functions __zyvon_console\" | grep -q 176"
chk tips "test -s /etc/zyvon/tips && ! test -s /etc/motd && sh -n /usr/local/bin/zyvon-tips && sh -n /usr/local/bin/zyvon-logo"
chk pointer-pink "grep -q \"176;0m\" /usr/local/bin/zyvon-console-font"
chk networkd-veth "grep -q \"^Unmanaged=yes\" /etc/systemd/network/05-zyvon-virtual.network && grep -q \"veth\\*\" /etc/systemd/network/05-zyvon-virtual.network && grep -q \"docker\\*\" /etc/systemd/network/05-zyvon-virtual.network"
chk serial-getty-present "grep -q \"^ExecCondition=.*stty -F /dev/%I\" /etc/systemd/system/serial-getty@.service.d/zyvon-present.conf"
chk tmpfiles-syntax "! systemd-tmpfiles --dry-run --create /etc/tmpfiles.d/debian.conf 2>&1 | grep -qi \"syntax error\" && grep -qF \"KEYMAP=us\\nFONT=zyvon16\\n\" /etc/tmpfiles.d/debian.conf"
chk zyvon-session "[ -x /usr/local/bin/zyvon-session ] && sh -n /usr/local/bin/zyvon-session && zyvon-session --help | grep -q setup"
chk console-font-24 "[ -f /usr/share/consolefonts/zyvon24.psf.gz ] && grep -q \"WANT=24\" /usr/local/bin/zyvon-console-font"
case "$ED" in
  2)
    # Server: the letters fonts (Cyrillic, Greek, all European Latin), and a UTF-8 locale that exists.
    chk console-letters "( for s in 16 24 32; do f=/usr/share/consolefonts/zyvon\$s.psf.gz; zcat \$f | grep -aq Ж && zcat \$f | grep -aq λ && zcat \$f | grep -aq ł || exit 1; done )"
    chk locale-utf8 "grep -qx LANG=C.UTF-8 /etc/locale.conf && sh -n /etc/profile.d/zyvon-locale.sh"
    chk locale-ssh-fallback "env -i LANG=et_EE.UTF-8 LC_ALL=et_EE.UTF-8 /bin/sh -c \". /etc/profile.d/zyvon-locale.sh; /usr/bin/env\" > /tmp/zl && grep -qx LANG=C.UTF-8 /tmp/zl && ! grep -q ^LC_ALL= /tmp/zl" ;;
  *)
    chk console-braille "zcat /usr/share/consolefonts/zyvon16.psf.gz | grep -aq ⣿" ;;
esac
chk mouse-setup "[ -L /etc/systemd/system/multi-user.target.wants/zyvon-mouse-setup.service ] && grep -qF \"ConditionPathExists=!/usr/sbin/gpm\" /etc/systemd/system/zyvon-mouse-setup.service && [ -x /usr/sbin/gpm ]"
echo ===DUXDM; pkx install duxdm >/tmp/t.log 2>&1; chk pkx-duxdm "command -v duxdm && dpkg -s duxdm" || tail -5 /tmp/t.log
echo ===RM; pacman -Rns --noconfirm sl pfetch peaclock >/tmp/t.log 2>&1; chk rm "! pacman -Qm | grep -q pfetch"
echo ===DONE
' > "$WORK/report.log" 2>&1 || rc=$?
rc=${rc:-0}

echo "=== REPORT ($ISO) rc=$rc ==="
cat "$WORK/report.log"
echo "=== END REPORT ==="
echo "PASS: $(grep -c '^PASS' "$WORK/report.log")  FAIL: $(grep -c '^FAIL' "$WORK/report.log")"
grep '^FAIL' "$WORK/report.log" && rc=1

"$HERE/safe-rm.sh" "$WORK" 2>/dev/null || true
exit $rc
