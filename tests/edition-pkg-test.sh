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
# The version the file name promises (zyvon-os-<version>-amd64.iso); the
# matrix checks the image against it (skipped for other file names).
ZYVON_EXPECT_VERSION=$(basename "$ISO" | sed -n 's/^zyvon-os-\(.*\)-amd64\.iso$/\1/p')
export ZYVON_EXPECT_VERSION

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
# chk returns 1 on FAIL, so "chk ... || tail -5 /tmp/t.log" shows the log.
ok() { echo "PASS $1"; }; bad() { echo "FAIL $1"; return 1; }
chk() { if eval "$2" >/dev/null 2>&1; then ok "$1"; else bad "$1"; fi; }
apt-get update -qq >/dev/null 2>&1
echo ===OS; head -3 /etc/os-release
ED=$(sed -n "s/^VARIANT_ID=edition-//p" /etc/os-release)
VID=$(sed -n "s/^VERSION_ID=//p" /etc/os-release | tr -d \")
echo ===IMAGE
# What the build promises, checked before anything below installs or tunes.
chk version-edition "test \"\${VID%%.*}\" = \"\$ED\""
[ -n "${ZYVON_EXPECT_VERSION:-}" ] && chk version-iso-name "test \"\$VID\" = \"\$ZYVON_EXPECT_VERSION\" && grep -qx \"export ZYVON_VERSION=\$VID\" /etc/profile.d/zyvon-version.sh && grep -qx \"DISTRIB_RELEASE=\$VID\" /etc/lsb-release"
chk one-kernel "test \$(ls /boot/vmlinuz-* | wc -l) = 1 && test -d /lib/modules/\$(ls /boot/vmlinuz-* | sed \"s,.*/vmlinuz-,,\")"
case "$ED" in
  1|4) chk kernel-zyvon "ls /boot/vmlinuz-* | grep -q -- -zyvon\$" ;;
  *) chk kernel-debian "ls /boot/vmlinuz-* | grep -q -- -amd64\$" ;;
esac
chk usr-lib-os-release "test ! -d /usr/lib/os-release && grep -qx ID=zyvon /usr/lib/os-release"
# The hook swaps the system bus for dbus-broker and only warns when apt fails there.
chk system-bus "dpkg -s dbus-broker && dpkg -s systemd-resolved && test \"\$(readlink /etc/systemd/system/dbus.service)\" = /usr/lib/systemd/system/dbus-broker.service"
# sshd makes its host keys on the first start: an image with keys would give every machine the same.
chk no-ssh-hostkeys "! ls /etc/ssh/ssh_host_* >/dev/null 2>&1 && grep -qx \"ExecStartPre=/usr/bin/ssh-keygen -A\" /etc/systemd/system/ssh.service.d/zyvon-hostkeys.conf"
[ "$ED" = 2 ] && chk sshd-enabled "test -e /etc/systemd/system/multi-user.target.wants/ssh.service"
pw_is() { h=$(getent shadow "$1" | cut -d: -f2); perl -e "exit(crypt(\$ARGV[0], \$ARGV[1]) eq \$ARGV[1] ? 0 : 1)" "$2" "$h"; }
chk live-user "id -nG zyvon | grep -qw sudo && id -nG zyvon | grep -qw netdev && id -nG zyvon | grep -qw video && pw_is zyvon zyvon"
case "$ED" in 4) SH=/usr/bin/fish ;; *) SH=/bin/bash ;; esac
chk login-shells "getent passwd zyvon | grep -q :\$SH\$ && getent passwd root | grep -q :\$SH\$"
# Every shipped shell script parses (bash -n / sh -n by its #! line).
bad_sh=""
for f in /usr/local/bin/* /usr/local/sbin/* /usr/local/lib/zyvon/* /usr/share/zyvon/extras/*.sh /etc/zyvon/autostart.d/*.sh /etc/profile.d/zyvon-*.sh /opt/zyvon/setup.sh /etc/grub.d/0*_zyvon* /etc/kernel/postinst.d/zz-zyvon* /etc/initramfs/post-update.d/zz-zyvon*; do
  [ -f "$f" ] || continue
  case "$(head -c 24 "$f" | tr -d "\000")" in
    "#!/bin/bash"*|"#!/usr/bin/env bash"*) bash -n "$f" 2>/dev/null || bad_sh="$bad_sh $f" ;;
    "#!/bin/sh"*) sh -n "$f" 2>/dev/null || bad_sh="$bad_sh $f" ;;
    *) case "$f" in *.sh) sh -n "$f" 2>/dev/null || bad_sh="$bad_sh $f" ;; esac ;;
  esac
done
chk scripts-syntax "test -z \"\$bad_sh\"" || echo "  syntax errors:$bad_sh"
echo ===USERS; if grep -E "promptli|zyvun" /etc/passwd; then bad legacy-users; else ok no-legacy-users; fi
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
echo ===DEBGET
# beszel-agent is in deb-get (and as -bin in the AUR): the vendor .deb comes first, nothing is built.
pkx install beszel-agent >/tmp/t.log 2>&1; chk debget "command -v beszel-agent && grep -qF \"[deb-get]\" /tmp/t.log && ! grep -qF \"[AUR]\" /tmp/t.log" || tail -5 /tmp/t.log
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
chk zyvon-fetch "zyvon-fetch >/tmp/zf 2>&1; grep -q \"> zyvon OS [0-9]\" /tmp/zf && [ \$(grep -c -e █ -e ▀ -e ▄ /tmp/zf) -ge 6 ] && ! grep -qi awk: /tmp/zf"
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
    # Server: the letters fonts (Cyrillic, Greek, all European Latin).
    chk console-letters "( for s in 16 24 32; do f=/usr/share/consolefonts/zyvon\$s.psf.gz; zcat \$f | grep -aq Ж && zcat \$f | grep -aq λ && zcat \$f | grep -aq ł || exit 1; done )" ;;
  *)
    chk console-braille "zcat /usr/share/consolefonts/zyvon16.psf.gz | grep -aq ⣿" ;;
esac
# A UTF-8 locale that exists (only C.UTF-8 is built in), also for an SSH
# client that sends its own LANG/LC_*.
chk locale-utf8 "grep -qx LANG=C.UTF-8 /etc/locale.conf && sh -n /etc/profile.d/zyvon-locale.sh"
chk locale-ssh-fallback "env -i LANG=et_EE.UTF-8 LC_ALL=et_EE.UTF-8 /bin/sh -c \". /etc/profile.d/zyvon-locale.sh; /usr/bin/env\" > /tmp/zl && grep -qx LANG=C.UTF-8 /tmp/zl && ! grep -q ^LC_ALL= /tmp/zl"
if [ "$ED" = 4 ]; then
    chk locale-fish-fallback "env -i HOME=/root PATH=/usr/bin:/bin LANG=et_EE.UTF-8 LC_ALL=et_EE.UTF-8 fish -c /usr/bin/env > /tmp/zl && grep -qx LANG=C.UTF-8 /tmp/zl && ! grep -q ^LC_ALL= /tmp/zl"
fi
chk mouse-setup "[ -L /etc/systemd/system/multi-user.target.wants/zyvon-mouse-setup.service ] && grep -qF \"ConditionPathExists=!/usr/sbin/gpm\" /etc/systemd/system/zyvon-mouse-setup.service && [ -x /usr/sbin/gpm ]"
echo ===DUXDM; pkx install duxdm >/tmp/t.log 2>&1; chk pkx-duxdm "command -v duxdm && dpkg -s duxdm" || tail -5 /tmp/t.log
chk duxdm-ctrl-keys "duxdm --help | grep -q Ctrl+Q"
echo ===NTOP
# ntop is gone from Debian 13 and its AUR package needs Python 2: pkx says
# so, installs the successor ntopng from the ntop Debian repo, and the AUR
# frontend refuses the python2 build in seconds (it used to compile for minutes).
pkx -Ss ntop >/tmp/s.log 2>&1; chk pkx-search-successor "head -1 /tmp/s.log | grep -q \"ntop → ntopng\""
S0=$(date +%s); pacman -S --noconfirm ntop >/tmp/t.log 2>&1; S1=$(date +%s)
chk aur-gone-runtime-fast "grep -q \"needs python2\" /tmp/t.log && [ \$((S1 - S0)) -lt 120 ]"
chk pkx-gone-python2 "! pkx install python2 >/tmp/t.log 2>&1 && grep -q \"end of life\" /tmp/t.log"
pkx install ntop >/tmp/t.log 2>&1; chk pkx-ntop-successor "dpkg -s ntopng && grep -q \"installing ntopng instead of ntop\" /tmp/t.log && grep -q apt-stable/trixie/ /etc/apt/sources.list.d/ntop-stable.list" || tail -5 /tmp/t.log
pkx install nvim >/tmp/t.log 2>&1; chk pkx-nvim-neovim "dpkg -s neovim && grep -q \"installing neovim instead of nvim\" /tmp/t.log"
echo ===LIBS
# Libraries Debian 13 does not have. Newer (a ready-made Arch program): they
# come with the program, for it alone, and go with it.
pkx -i ncspot >/tmp/t.log 2>&1; chk libs-newer "ncspot --version && [ -d /usr/lib/zyvon-libs/ncspot/lib ]" || tail -8 /tmp/t.log
chk libs-system-untouched "! ldconfig -p | grep -q zyvon-libs && dpkg -V libc6 libssl3t64"
pacman -R --noconfirm ncspot >/tmp/t.log 2>&1; chk libs-gone-with-program "[ ! -e /usr/lib/zyvon-libs/ncspot ]" || tail -5 /tmp/t.log
# Older (a .deb made for Debian 11): beside the current one, kept up to date.
for B in http://deb.debian.org/debian http://archive.debian.org/debian; do
    P=$(curl -sfL $B/dists/bullseye/main/binary-amd64/Packages.gz | zcat 2>/dev/null | sed -n "/^Package: wrk$/,/^$/s/^Filename: //p" | head -1)
    [ -n "$P" ] && curl -sfLo /tmp/wrk-old.deb $B/$P && break
done
pkx -i /tmp/wrk-old.deb >/tmp/t.log 2>&1; chk libs-older-deb "wrk --version 2>&1 | grep -q ^wrk && dpkg -s libssl1.1 && dpkg -s libssl3t64 && grep -q ^libssl1.1 /var/lib/zyvon/older-pkgs" || tail -8 /tmp/t.log
chk libs-dpkg-clean "[ -z \"\$(dpkg --audit)\" ]"
echo ===RM; pacman -Rns --noconfirm sl pfetch peaclock >/tmp/t.log 2>&1; chk rm "! pacman -Qm | grep -q pfetch"
echo ===TERM
# The console terminal: foot in cage on editions 1/3/4, plain on 2.
chk term-tool "sh -n /usr/local/bin/zyvon-term && zyvon-term status | grep -q \"zyvon-term 2\""
chk term-not-here "! zyvon-term auto </dev/null"
chk term-hook-bash "grep -q \"zyvon-term auto && exit\" /etc/zyvon/bashrc && bash -n /etc/zyvon/bashrc"
# A console login is the plain TTY; the modern terminal opens only on request.
chk term-default-plain "zyvon-term status | grep -q \"At console login: off\" && zyvon-term status | grep -q \"plain TTY\""
# Console keyboard: US at the login prompt, the chosen layout after login
# (PAM runs zyvon-kb; no /dev/ttyN in this chroot, so nothing is loaded).
chk kb-pam "grep -q \"^session.*pam_exec.so quiet /usr/local/bin/zyvon-kb --pam\" /etc/pam.d/login && ! test -e /etc/zyvon/autostart.d/15-keymap.sh"
chk kb-help "sh -n /usr/local/bin/zyvon-kb && zyvon-kb --help | grep -q \"login prompt is always US\" && ! zyvon-kb --bogus 2>/dev/null && ! zyvon-kb xx 2>/dev/null && grep -qx XKBLAYOUT=.us. /etc/default/keyboard"
chk kb-layout "zyvon-kb et && grep -qx ee /etc/zyvon/keymap && zcat /var/lib/zyvon/kb-user.kmap.gz | grep -q U+00f5 && grep -qx XKBLAYOUT=.us. /etc/default/keyboard && zyvon-kb | grep -q Estonian && zyvon-kb us && ! test -e /var/lib/zyvon/kb-user.kmap.gz"
chk kb-pam-run "PAM_TYPE=open_session PAM_TTY=tty1 zyvon-kb --pam && PAM_TYPE=close_session PAM_TTY=tty1 zyvon-kb --pam"
# -h/--help answers before any sudo; unknown arguments exit 2 (zyvon-fast
# --help used to purge the packages).
chk help-first "(for c in zyvon-fast zyvon-norm zyvon-mouse zyvon-migrate zyvon-console-font zyvon-tips zyvon-logo zyvon-kb zyvon-term; do \$c --help | grep -q . || exit 1; \$c --bogus >/dev/null 2>&1; [ \$? = 2 ] || exit 1; done)"
case "$ED" in
  2)
    chk term-plain-server "! dpkg -s foot && ! dpkg -s cage" ;;
  *)
    chk term-pkgs "dpkg -s cage && dpkg -s foot && dpkg -s fonts-jetbrains-mono && dpkg -s fonts-noto-color-emoji"
    chk term-config "XDG_RUNTIME_DIR=/tmp foot --check-config -c /etc/zyvon/foot.ini > /tmp/fc 2>&1 && ! grep -qiE \"warn|err\" /tmp/fc" || cat /tmp/fc
    # As started by zyvon-term: pitch black, the console cell size (12x24 here).
    chk term-tty-look "grep -qx background=000000 /etc/zyvon/foot.ini && XDG_RUNTIME_DIR=/tmp foot --check-config -c /etc/zyvon/foot.ini -o font=JetBrains\\ Mono:pixelsize=20.000 -o line-height=24px > /tmp/fc 2>&1 && ! grep -qiE \"warn|err\" /tmp/fc" || cat /tmp/fc
    chk term-fonts "fc-match \"JetBrains Mono\" | grep -q JetBrains && fc-match emoji | grep -qi \"color emoji\" && ls /var/cache/fontconfig/*cache* >/dev/null"
    chk term-fast-keeps "grep -q \"DejaVu fonts stay\" /usr/local/bin/zyvon-fast && ! grep -q zyvon-term /usr/local/bin/zyvon-fast" ;;
esac
[ "$ED" = 4 ] && chk term-hook-fish "grep -q \"zyvon-term auto; and exit\" /etc/fish/conf.d/zyvon.fish && fish -n /etc/fish/conf.d/zyvon.fish"
echo ===MEMORY
chk zram-config "dpkg -s systemd-zram-generator && grep -qF \"zram-size = min(ram, 8192)\" /etc/systemd/zram-generator.conf && [ -x /usr/lib/systemd/system-generators/zram-generator ]"
chk earlyoom-on "dpkg -s earlyoom && [ -e /etc/systemd/system/multi-user.target.wants/earlyoom.service ] && grep -q \"^ExecStart=/usr/bin/earlyoom -r 0\" /etc/systemd/system/earlyoom.service.d/zyvon.conf"
EA=$(sed -n "s|^ExecStart=/usr/bin/earlyoom ||p" /etc/systemd/system/earlyoom.service.d/zyvon.conf | sed "s/[\$][\$]/\$/g")
eval "timeout 2 earlyoom $EA --dryrun" >/tmp/eo 2>&1; EARC=$?
chk earlyoom-args "test $EARC = 124" || cat /tmp/eo
chk earlyoom-ram-only "grep -q \"swap free <= 100.00%\" /tmp/eo"
chk memory-tunables "grep -qx \"vm.page-cluster = 0\" /etc/sysctl.d/90-zyvon.conf && grep -q lru_gen/min_ttl_ms /etc/tmpfiles.d/zyvon-memory.conf"
echo ===DRIVERS
# zyvon-driver: there, able to work (keys, backports), quiet by itself.
chk driver-tool "sh -n /usr/local/bin/zyvon-driver && zyvon-driver --version | grep -q ^zyvon-driver && zyvon-driver check | grep -q \"^This computer:\""
chk driver-keys "[ -s /usr/share/zyvon/drivers/nvidia-debian13.gpg ] && [ -s /usr/share/zyvon/drivers/nvidia-debian12.gpg ]"
chk driver-units "[ -L /etc/systemd/system/multi-user.target.wants/zyvon-driver.service ] && [ -L /etc/systemd/system/timers.target.wants/zyvon-driver-pending.timer ] && grep -q ConditionPathIsDirectory=/var/lib/dkms /etc/systemd/system/zyvon-driver.service"
chk driver-nvidia-name "sh -n /usr/share/zyvon/extras/nvidia-driver.sh && grep -q \"zyvon-driver install nvidia\" /usr/share/zyvon/extras/nvidia-driver.sh"
chk refresh-rate-hook "sh -n /etc/X11/Xsession.d/38zyvon-refresh && grep -q \"zyvon-session refresh\" /etc/X11/Xsession.d/38zyvon-refresh && zyvon-session refresh"
chk driver-build-jobs "( . /etc/dkms/framework.conf.d/zyvon.conf; [ \"\$parallel_jobs\" -ge 1 ] && [ \"\$parallel_jobs\" -le \"\$(nproc)\" ] )"
chk wifi-tool "sh -n /usr/local/bin/zyvon-wifi && zyvon-wifi --help | grep -q \"zyvon-wifi join\""
chk wifi-networkmanager "grep -q \"^ExecStartPre=-+/usr/local/bin/zyvon-wifi handover\" /etc/systemd/system/NetworkManager.service.d/zyvon-wifi.conf"
echo ===NETWORK
# GNOME and KDE bring NetworkManager: it then runs the network alone, and
# systemd-networkd comes back when it goes. (The apt hook sees to both.)
NW=/etc/systemd/system/multi-user.target.wants
chk network-networkd "[ -L $NW/systemd-networkd.service ] && [ ! -e $NW/NetworkManager.service ]"
apt-get install -y -qq network-manager >/tmp/t.log 2>&1; chk network-one-program "[ -e $NW/NetworkManager.service ] && [ ! -e $NW/systemd-networkd.service ]" || tail -5 /tmp/t.log
apt-get purge -y -qq network-manager >/tmp/t.log 2>&1; chk network-comes-back "[ -L $NW/systemd-networkd.service ] && [ ! -e /var/lib/zyvon/networkmanager ]" || tail -5 /tmp/t.log
echo ===DRIVERS-2
[ "$ED" = 2 ] || chk video-decoding "[ -e /usr/lib/x86_64-linux-gnu/dri/iHD_drv_video.so ] && [ -e /usr/lib/x86_64-linux-gnu/dri/radeonsi_drv_video.so ]"
# Firmware as new as the hardware, without what no PC needs.
chk firmware-new "[ -e /lib/firmware/mediatek/WIFI_RAM_CODE_MT7902_1.bin ] && [ -e /lib/firmware/rtl_nic/rtl8127a-1.fw ] && dpkg-query -W firmware-iwlwifi | grep -q bpo13"
# The firmware reads this from the stick: nothing large that only comes into use later
chk live-initramfs "lsinitramfs /boot/initrd.img-* > /tmp/li && grep -q usr/bin/zyvon-qr /tmp/li && grep -q /nvme /tmp/li && ! grep -qE \"firmware/nvidia|nouveau\" /tmp/li && test \$(stat -c %s /boot/initrd.img-*) -lt 80000000"
chk firmware-sound "[ -s /lib/firmware/intel/sof-ipc4/ptl/sof-ptl.ri ] && [ -s /lib/firmware/intel/sof-ipc4/mtl/sof-mtl.ri ] && dpkg-query -W libc6 | grep -q 2[.]41- && ! grep -rqs forky /etc/apt"
chk firmware-lean "! dpkg -s firmware-marvell-prestera >/dev/null 2>&1 && ! dpkg -s firmware-nvidia-tesla-535-gsp >/dev/null 2>&1"
chk firmware-common "for p in amd-graphics intel-graphics nvidia-graphics iwlwifi realtek atheros mediatek brcm80211 misc-nonfree sof-signed; do dpkg -s firmware-\$p >/dev/null 2>&1 || exit 1; done"
# The newest NVIDIA cards start with these files only; the Debian kernel does not
# know them.
if ls -d /lib/modules/*-zyvon >/dev/null 2>&1; then
    chk firmware-rtx50 "[ -s /lib/firmware/nvidia/gb203/gsp/gsp-570.144.bin ] && [ -s /lib/firmware/nvidia/tu102/gsp/gsp-570.144.bin ]"
else
    chk firmware-nvidia-small "[ ! -e /lib/firmware/nvidia/gb203 ] && [ -s /lib/firmware/nvidia/tu102/gsp/gsp-535.113.01.bin ]"
fi
chk backports-quiet "apt-cache policy | grep -A1 trixie-backports | grep -q . || true; ! apt-get -s upgrade 2>/dev/null | grep -q \"^Inst.*bpo\""
if ls -d /lib/modules/*-zyvon >/dev/null 2>&1; then
    ZK=$(basename "$(ls -d /lib/modules/*-zyvon | tail -1)")
    chk kernel-headers "[ -e /lib/modules/$ZK/build/Module.symvers ] && [ -x /lib/modules/$ZK/build/scripts/mod/modpost ] && [ -x /lib/modules/$ZK/build/tools/objtool/objtool ]"
    # They really build a module for this kernel.
    mkdir -p /tmp/km && printf "obj-m := zt.o\n" > /tmp/km/Makefile && printf "#include <linux/module.h>\nMODULE_LICENSE(\"GPL\");\nMODULE_DESCRIPTION(\"t\");\nstatic int __init i(void) { return 0; }\nstatic void __exit e(void) { }\nmodule_init(i);\nmodule_exit(e);\n" > /tmp/km/zt.c
    chk kernel-module-builds "make -s -C /lib/modules/$ZK/build M=/tmp/km modules && modinfo -F vermagic /tmp/km/zt.ko | grep -q \"^$ZK \""
fi
echo ===BOOT
# The image: boot-speed defaults, but still a working live USB.
chk boot-tune-tool "sh -n /usr/local/sbin/zyvon-boot-tune && [ -L /etc/systemd/system/timers.target.wants/zyvon-boot-tune.timer ] && grep -q \"apply --if-needed\" /etc/systemd/system/zyvon-boot-tune.service"
chk grub-no-menu "grep -qx GRUB_TIMEOUT=0 /etc/default/grub && grep -qx GRUB_TIMEOUT_STYLE=menu /etc/default/grub && ! grep -q ^GRUB_RECORDFAIL_TIMEOUT=[1-9] /etc/default/grub && [ -x /etc/grub.d/02_zyvon_bootcheck ] && [ -x /etc/grub.d/01_zyvon ]"
# The boot screen, zyvon-qr and the recovery screen.
chk boot-screen "zyvon-qr -V && [ -L /etc/systemd/system/sysinit.target.wants/zyvon-bootscreen.service ] && [ -L /etc/systemd/system/multi-user.target.wants/zyvon-bootscreen-end.service ]"
chk boot-screen-units "systemd-analyze verify /etc/systemd/system/zyvon-bootscreen.service /etc/systemd/system/zyvon-bootscreen-end.service /etc/systemd/system/zyvon-recovery.service 2>&1 | grep zyvon-; [ \$? = 1 ]"
chk recovery-screen "[ -f /etc/systemd/system/emergency.service.d/zyvon-screen.conf ] && [ -f /etc/systemd/system/rescue.service.d/zyvon-screen.conf ] && sh -n /usr/local/lib/zyvon/repair && zyvon-recovery -h | grep -qi password"
chk qr-options "zyvon-qr -h | grep -q \"zyvon-qr -t -Y\" && ! zyvon-qr -l 0 && ! zyvon-qr -z"
chk duxdm-fast "grep -qx Type=simple /etc/systemd/system/duxdm.service.d/zyvon-screen.conf"
# The live USB has the boot screen in its own initramfs, without the parts for an installed system.
chk live-boot-screen "lsinitramfs /boot/initrd.img-\$(ls /lib/modules | sort -V | tail -1) > /tmp/lv.lst && grep -qx usr/bin/zyvon-qr /tmp/lv.lst && grep -qx scripts/init-top/00-zyvon-screen /tmp/lv.lst && grep -q ^scripts/live /tmp/lv.lst && ! grep -qx usr/sbin/udevadm /tmp/lv.lst"
chk no-build-paths "! grep -aqE \"/home/[a-z0-9_-]+/[.](cargo|rustup)\" /usr/local/bin/pkx /usr/local/bin/zyvon-install /usr/local/bin/zyvon-qr"
chk no-boot-chooser "[ ! -e /usr/local/bin/zyvon-bootkey ] && [ ! -e /etc/systemd/system/zyvon-bootkey.service ]"
chk grub-snippets "sh /etc/grub.d/01_zyvon > /tmp/g1 && grub-script-check /tmp/g1 && ZYVON_GRUB_CHECK=1 sh /etc/grub.d/02_zyvon_bootcheck > /tmp/g2 && grep -q save_env /tmp/g2 && grub-script-check /tmp/g2"
# A kernel without a signature on a PC with Secure Boot: the screen says so.
chk secure-boot-text "ZYVON_GRUB_CHECK=refused sh /etc/grub.d/02_zyvon_bootcheck > /tmp/g3 && grep -q \"Secure Boot is switched on\" /tmp/g3 && grep -q fwsetup /tmp/g3 && grub-script-check /tmp/g3 && ! grep -q \"Secure Boot is\" /tmp/g2"
chk image-keeps-live "dpkg -s live-boot && [ ! -e /etc/initramfs-tools/conf.d/zyvon.conf ]"
chk gpm-no-sleep "[ -x /usr/local/lib/zyvon/gpm-start ] && sh -n /usr/local/lib/zyvon/gpm-start && grep -qx ExecStart=/usr/local/lib/zyvon/gpm-start /etc/systemd/system/gpm.service.d/zyvon-fast.conf"
chk timers-later "grep -qx OnBootSec=15min /etc/systemd/system/apt-daily.timer.d/zyvon-later.conf && grep -qx Persistent=false /etc/systemd/system/logrotate.timer.d/zyvon-later.conf"
# What every start logged as an error although nothing was wrong.
chk no-boot-errors "grep -qx -- \"-kernel.unprivileged_userns_clone = 1\" /etc/sysctl.d/50-bubblewrap.conf && [ \"\$(readlink /etc/systemd/system-generators/systemd-ssh-generator)\" = /dev/null ] && grep -qx ConfigurationDirectoryMode=0755 /etc/systemd/system/bluetooth.service.d/zyvon.conf && grep -q lib/zyvon/package-fixes /etc/apt/apt.conf.d/99zyvon-os-release"
chk sound-rule "[ ! -e /usr/lib/udev/rules.d/90-alsa-restore.rules ] || udevadm verify /usr/lib/udev/rules.d/90-alsa-restore.rules"
chk trim-on "[ \"\$(readlink /etc/systemd/system/fstrim.timer)\" != /dev/null ]"
chk on-demand "[ ! -e /etc/systemd/system/multi-user.target.wants/polkit.service ] && [ ! -e /etc/systemd/user/default.target.wants/mpris-proxy.service ] && [ ! -e /etc/systemd/system/multi-user.target.wants/networking.service ]"
chk migrate-quick "grep -q boot-stamp /usr/local/sbin/zyvon-migrate && sh -n /usr/local/sbin/zyvon-migrate"
# An installed system: what the installer runs in its chroot.
printf "UUID=0000 / ext4 defaults,noatime 0 1\nUUID=1111 /boot/efi vfat umask=0077 0 1\nUUID=2222 none swap sw 0 0\n" > /etc/fstab
# smartd enabled (as on a PC that installed smartmontools): it moves to
# zyvon-later.target, started a minute after the boot.
ln -sf /usr/lib/systemd/system/smartmontools.service /etc/systemd/system/multi-user.target.wants/smartmontools.service
zyvon-boot-tune apply > /tmp/tune.log 2>&1; cat /tmp/tune.log
K=$(ls /lib/modules | sort -V | tail -1)
chk tune-initramfs-small "[ \$(stat -c %s /boot/initrd.img-\$K) -lt 45000000 ] && grep -qx MODULES=list /etc/initramfs-tools/conf.d/zyvon.conf"
lsinitramfs /boot/initrd.img-$K > /tmp/ird.lst 2>/dev/null
# a driver counts when it is in the initramfs or built into the kernel (the zyvon kernel)
cat /tmp/ird.lst /lib/modules/$K/modules.builtin > /tmp/ird2.lst 2>/dev/null
chk tune-initramfs-disks "grep -q /nvme.ko /tmp/ird2.lst && grep -q /ahci.ko /tmp/ird2.lst && grep -q /virtio_blk.ko /tmp/ird2.lst && grep -q /usb-storage.ko /tmp/ird2.lst && grep -q /xhci-pci.ko /tmp/ird2.lst && grep -q /usbhid.ko /tmp/ird2.lst && grep -q /ext4.ko /tmp/ird2.lst"
chk tune-initramfs-trim "! grep -qE \"/(amdgpu|i915|nouveau|iwlwifi|cxgb4|qla2xxx)\\.ko\" /tmp/ird.lst && ! grep -q scripts/live /tmp/ird.lst"
chk tune-boot-screen "grep -qx usr/bin/zyvon-qr /tmp/ird.lst && grep -qx scripts/init-top/00-zyvon-screen /tmp/ird.lst && grep -qx scripts/init-bottom/zyvon-screen /tmp/ird.lst && grep -qx scripts/panic/zyvon-recovery /tmp/ird.lst"
# An initramfs with something missing or cut short (a full disk) is refused; the
# one before it stays, and the third start takes it.
rm -rf /tmp/ird; mkdir /tmp/ird; unmkinitramfs /boot/initrd.img-$K /tmp/ird 2>/dev/null; D=/tmp/ird; [ -d $D/main ] && D=$D/main
cp -a /etc/zyvon/initramfs-modules /tmp/mods 2>/dev/null; echo ext4 >> /etc/zyvon/initramfs-modules
CHECK="env DESTDIR=$D version=$K sh /etc/initramfs-tools/hooks/zz-zyvon-check"
chk initramfs-check "$CHECK"
truncate -s 100000 $D/usr/bin/zyvon-qr
chk initramfs-check-cut "! $CHECK && $CHECK 2>&1 | grep -q \"not complete (/usr/local/bin/zyvon-qr)\""
cp /usr/local/bin/zyvon-qr $D/usr/bin/zyvon-qr; find $D/ -name "ext4.ko*" -delete
chk initramfs-check-driver "! $CHECK && $CHECK 2>&1 | grep -q \"not complete (.*ext4.ko\""
rm -rf /tmp/ird; [ -f /tmp/mods ] && mv /tmp/mods /etc/zyvon/initramfs-modules || rm -f /etc/zyvon/initramfs-modules
chk initramfs-before "[ -x /etc/grub.d/11_zyvon_before ] && sh -n /etc/grub.d/11_zyvon_before && sh -n /usr/local/lib/zyvon/repair"
chk tune-crash-restarts "grep -q \"^GRUB_CMDLINE_LINUX_DEFAULT=.*panic=30\" /etc/default/grub && grep -q param.conf /etc/initramfs-tools/scripts/init-top/00-zyvon-screen"
chk tune-live-gone "! dpkg -s live-boot && ! dpkg -s live-tools"
chk tune-fstab "grep -q x-systemd.automount /etc/fstab && grep -q sw,nofail /etc/fstab"
chk tune-grub "grep -q \"loglevel=3\" /etc/default/grub && [ -f /var/lib/zyvon/boot-tune/tuned ]"
chk tune-again-quiet "! zyvon-boot-tune apply --if-needed 2>&1 | grep -q \"small initramfs\""
chk tune-defer "[ ! -e /etc/systemd/system/multi-user.target.wants/smartmontools.service ] && [ -L /etc/systemd/system/zyvon-later.target.wants/smartmontools.service ] && grep -qx OnBootSec=60s /etc/systemd/system/zyvon-later.timer && [ -L /etc/systemd/system/timers.target.wants/zyvon-later.timer ]"
chk pcspkr-one-driver "grep -qx \"blacklist snd_pcsp\" /etc/modprobe.d/zyvon-pcspkr.conf"
chk tune-version "zyvon-boot-tune --version | grep -q \" 1.3\""
echo ===MIGRATE-REFS
# A unit written by the user that calls an old /usr/local/sbin/promptli-* script:
# migrate renames both, and the unit calls the new name (it failed with 203/EXEC).
printf "#!/bin/sh\ntrue\n" > /usr/local/sbin/promptli-demo.sh; chmod 755 /usr/local/sbin/promptli-demo.sh
printf "[Service]\nExecStart=/usr/local/sbin/promptli-demo.sh\n" > /etc/systemd/system/promptli-demo.service
zyvon-migrate > /tmp/mig.log 2>&1
chk migrate-sbin-refs "grep -qx ExecStart=/usr/local/sbin/zyvon-demo.sh /etc/systemd/system/zyvon-demo.service && test -x /usr/local/sbin/zyvon-demo.sh && ! test -e /usr/local/sbin/promptli-demo.sh" || cat /tmp/mig.log
echo ===UPDATE-CMD
# One update command (pkx -Syu). zyvon-update --check needs no root: as a user
# it must not hit apt locks (it used to, and every other step asked polkit).
chk update-help-pkx "zyvon-update --help | grep -q \"sudo pkx -Syu\""
chk update-check-user "su - zyvon -c \"zyvon-update --check\" </dev/null > /tmp/uc.log 2>&1 && ! grep -qiE \"lock|permission denied\" /tmp/uc.log" || cat /tmp/uc.log
echo ===BRANDING
# A Debian base-files upgrade rewrites os-release and the dpkg vendor: the apt
# hook puts zyvon back (reinstall, or the upgrade when this version is gone).
apt-get install --reinstall -y -q -o Dpkg::Options::=--force-confold base-files >/tmp/bf.log 2>&1 || apt-get install -y -q -o Dpkg::Options::=--force-confold base-files >>/tmp/bf.log 2>&1
chk os-release-guard "grep -qx ID=zyvon /etc/os-release && grep -qx ID=zyvon /usr/lib/os-release && test \"\$(dpkg-vendor --query Vendor)\" = zyvon" || tail -5 /tmp/bf.log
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
