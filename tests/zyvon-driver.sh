#!/bin/sh
# zyvon-driver's decisions, offline and as a normal user, with a pretend
# /sys, /etc and package database:
#   tests/zyvon-driver.sh [path/to/zyvon-driver]
#  * each NVIDIA card gets the driver branch NVIDIA lists for it, and cards
#    too old for both stay on nouveau
#  * what the user set is left alone: a driver in use, .run, X configuration,
#    a module switched off, driver.conf; a zyvon or package file is not theirs
#  * a 32-bit library does not count for the 64-bit one, a half-installed
#    driver counts as installed
#  * missing firmware is found in Debian's lists; optional files are ignored
#  * the list for the installer
set -u
D="${1:-$(dirname "$0")/../tools/zyvon-driver}"
T=$(mktemp -d) || exit 1
trap 'rm -rf "$T"' EXIT
fails=0
ok()  { echo "ok   $1"; }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }
is()  { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1: got '$2', want '$3'"; fi; }

# The tool with its own directories moved here and the test's commands first.
mkdir -p "$T/bin" "$T/etc/modprobe.d" "$T/etc/X11/xorg.conf.d" "$T/etc/zyvon" "$T/lib/firmware" "$T/cache" "$T/sys"
sed -e "s#^PATH=/usr/local/sbin#PATH=$T/bin:/usr/local/sbin#" -e "s#/etc/#$T/etc/#g" -e "s#/lib/firmware/#$T/lib/firmware/#g" \
    -e "s#/var/cache/zyvon#$T/cache#g" -e "s#/usr/bin/nvidia-uninstall#$T/nvidia-uninstall#g" "$D" > "$T/tool"
PK="$T/packages"; : > "$PK"; export PK
# packages: name arch status version source
cat > "$T/bin/dpkg-query" <<'X'
#!/bin/sh
f=""; n=""
while [ $# -gt 0 ]; do case "$1" in -W) ;; -f) f=$2; shift ;; *) n="$n $1" ;; esac; shift; done
awk -v names="$n" -v f="$f" 'BEGIN { c = split(names, w, " ") }
  { hit = (c == 0); for (i = 1; i <= c; i++) if (w[i] == $1 || w[i] == $1 ":" $2) hit = 1
    if (!hit) next; o = f; gsub(/\\n/, "\n", o); gsub(/\$\{db:Status-Status\}/, $3, o); gsub(/\$\{Architecture\}/, $2, o)
    gsub(/\$\{Package\}/, $1, o); gsub(/\$\{Version\}/, $4, o); gsub(/\$\{source:Package\}/, $5, o); printf "%s", o; any = 1 }
  END { exit !any }' "$PK"
X
printf '#!/bin/sh\ncase "$1" in --print-foreign-architectures) [ -e "%s/i386" ] && echo i386 ;; -S) grep -qx "$2" "%s/owned" 2>/dev/null ;; esac\n' "$T" "$T" > "$T/bin/dpkg"
printf '#!/bin/sh\ncat "%s/held" 2>/dev/null; true\n' "$T" > "$T/bin/apt-mark"
printf '#!/bin/sh\nexit 0\n' > "$T/bin/apt-get"
printf '#!/bin/sh\ngrep -qxF -- "$*" "%s/modules" 2>/dev/null || exit 1\ncase "$*" in *version*) echo 620.70.10 ;; esac\n' "$T" > "$T/bin/modinfo"
printf '#!/bin/sh\nexit 1\n' > "$T/bin/modprobe"; cp "$T/bin/modprobe" "$T/bin/curl"; cp "$T/bin/modprobe" "$T/bin/lsusb"
printf '#!/bin/sh\necho none\n' > "$T/bin/systemd-detect-virt"
cat > "$T/bin/lspci" <<'X'
#!/bin/sh
for a; do s=$a; done
case "$s" in
  *65:00.0) echo '0000:65:00.0 "VGA compatible controller" "NVIDIA Corporation" "TU106 [GeForce RTX 2060 Rev. A]" -ra1 "Gigabyte" "Device 37d9"' ;;
  *03:00.0) echo '0000:03:00.0 "VGA compatible controller" "Advanced Micro Devices, Inc. [AMD/ATI]" "Renoir [Radeon Vega Series / Radeon Vega Mobile Series]" -rc2 "Lenovo" "x"' ;;
  *) echo '0000:01:00.0 "Network controller" "Intel Corporation" "Wi-Fi 6 AX200" -r1a "Intel" "x"' ;;
esac
X
chmod +x "$T"/bin/*
ZYVON_DRIVER_SYS="$T/sys"; ZYVON_DRIVER_KLOG="$T/klog"; ZYVON_DRIVER_KERNEL=7.3.8-test
export ZYVON_DRIVER_SYS ZYVON_DRIVER_KLOG ZYVON_DRIVER_KERNEL; : > "$T/klog"
card() {   # <slot> <class> <vendor> <device> [driver]
    p="$T/sys/bus/pci/devices/$1"; rm -rf "$p"; mkdir -p "$p"; echo "$2" > "$p/class"; echo "$3" > "$p/vendor"; echo "$4" > "$p/device"
    [ -z "${5:-}" ] || { mkdir -p "$T/sys/bus/pci/drivers/$5"; ln -s "../../drivers/$5" "$p/driver"; }
}
none() { rm -rf "$T/sys/bus"; mkdir -p "$T/sys/bus/pci/devices"; }
run() { sh "$T/tool" "$@" 2>&1; }
row() { run list | awk -F'\t' -v i="$1" '$2 == i { print $1 "|" $4; exit }'; }

mesa() { printf '%s\n' "libgl1-mesa-dri amd64 installed 25 mesa" "mesa-vulkan-drivers amd64 installed 25 mesa" \
    "libva-drm2 amd64 installed 2 libva" "libva-x11-2 amd64 installed 2 libva" "mesa-va-drivers amd64 installed 25 mesa" \
    "amd64-microcode amd64 installed 3 a" "intel-microcode amd64 installed 3 i"; }
mesa > "$PK"

# ── Which driver for which card ──
for c in "0x1e02 620" "0x1f08 620" "0x2684 620" "0x31c3 620" "0x1340 580" "0x1c03 580" "0x1df6 580" "0x12ba none" "0x0fc6 none" "0x0191 none"; do
    none; card 0000:65:00.0 0x030000 0x10de "${c% *}" nouveau
    r=$(row nvidia); case "$r" in missing*"driver 620"*) g=620 ;; missing*"driver 580"*) g=580 ;; ok*) g=none ;; *) g="? $r" ;; esac
    is "card ${c% *}" "$g" "${c#* }"
done
card 0000:65:00.1 0x030200 0x10de 0x1c03 nouveau; card 0000:65:00.0 0x030000 0x10de 0x1f08 nouveau
case "$(row nvidia)" in *"driver 580"*) ok "a new and an older card together: the branch for both" ;; *) bad "two cards: $(row nvidia)" ;; esac
none; card 0000:65:00.0 0x030000 0x10de 0x1f08 nouveau
is "its name" "$(row nvidia | cut -d'|' -f2 | cut -d: -f1)" "NVIDIA GeForce RTX 2060"
: > "$PK"; is "on a server it is optional" "$(row nvidia | cut -d'|' -f1)" optional; mesa > "$PK"

# ── The user's own choices ──
state() { row nvidia | cut -d'|' -f1; }
printf 'Section "Monitor"\n Identifier "a"\nEndSection\nSection "Device"\n  Identifier "b"\n  # Driver "nvidia"\n  Driver "modesetting"\nEndSection\n' > "$T/etc/X11/xorg.conf.d/20.conf"
is "an X configuration with another driver" "$(state)" yours; rm "$T/etc/X11/xorg.conf.d/20.conf"
echo 'blacklist nvidia' > "$T/etc/modprobe.d/my.conf"; is "nvidia switched off by the user" "$(state)" yours
printf '%s\n' "$T/etc/modprobe.d/my.conf" > "$T/owned"; is "a package's file is not the user's" "$(state)" missing; rm "$T/owned"
printf '# zyvon: x\nblacklist nvidia\n' > "$T/etc/modprobe.d/my.conf"; is "nor is one of zyvon's" "$(state)" missing; rm "$T/etc/modprobe.d/my.conf"
for v in keep open; do echo "GPU=$v" > "$T/etc/zyvon/driver.conf"; is "GPU=$v" "$(state)" yours; done; rm "$T/etc/zyvon/driver.conf"
card 0000:65:00.0 0x030000 0x10de 0x1f08 nvidia; is "NVIDIA's driver in use" "$(state)" ok
card 0000:65:00.0 0x030000 0x10de 0x1f08 nouveau; echo "-k 7.3.8-test nvidia" > "$T/modules"; is "installed, not started yet" "$(state)" restart; rm "$T/modules"
echo "nvidia-driver amd64 installed 550.163.01-2 nvidia-graphics-drivers" >> "$PK"
is "installed without a module" "$(row nvidia | sed 's/^\([a-z]*\)|.*the installed NVIDIA driver has no module.*/\1 broken/')" "missing broken"
mesa > "$PK"; echo "nvidia-driver amd64 unpacked 550.163.01-2 nvidia-graphics-drivers" >> "$PK"
case "$(row nvidia)" in *"has no module"*) ok "stuck half-way counts as installed" ;; *) bad "half-installed: $(row nvidia)" ;; esac
mesa > "$PK"; echo "nvidia-driver amd64 config-files 550.163.01-2 nvidia-graphics-drivers" >> "$PK"
case "$(row nvidia)" in *"driver 620"*) ok "leftover settings do not" ;; *) bad "config-files: $(row nvidia)" ;; esac
mesa > "$PK"; : > "$T/nvidia-uninstall"; is "NVIDIA's .run installer" "$(state)" yours; rm "$T/nvidia-uninstall"

# ── Mesa and video ──
none; card 0000:03:00.0 0x030000 0x1002 0x1636 amdgpu
is "AMD: everything there" "$(row opengl | cut -d'|' -f1)$(row video | cut -d'|' -f1)" okok
is "a name with two models" "$(row graphics | cut -d'|' -f2)" "AMD Radeon Vega Series (amdgpu)"
: > "$T/i386"; is "32-bit programs need theirs too" "$(row opengl | cut -d'|' -f1)" missing
printf '%s\n' "libgl1-mesa-dri i386 installed 25 mesa" "mesa-vulkan-drivers i386 installed 25 mesa" >> "$PK"
is "both kinds installed" "$(row opengl | cut -d'|' -f1)" ok; rm "$T/i386"
sed -i '/amd64 installed 25 mesa/d' "$PK"; echo "xserver-xorg-core amd64 installed 2 x" >> "$PK"
is "the 32-bit one does not count for 64 bits" "$(row opengl | cut -d'|' -f1)" missing; mesa > "$PK"
none; card 0000:03:00.0 0x030000 0x8086 0x9a49 i915; is "Intel: video decoding is missing" "$(row video | cut -d'|' -f1)" missing
echo 'SKIP="printer video"' > "$T/etc/zyvon/driver.conf"; is "SKIP" "$(row video | cut -d'|' -f1)" yours; rm "$T/etc/zyvon/driver.conf"
printf 'i965-va-driver-shaders\nintel-media-va-driver-non-free\n' > "$T/held"; is "packages on hold are left" "$(row video | cut -d'|' -f1)" ok; rm "$T/held"
echo "intel-media-va-driver amd64 installed 25 i" >> "$PK"; echo "i965-va-driver amd64 installed 2 i" >> "$PK"
is "the other Intel driver stays" "$(row video | cut -d'|' -f1)" ok; mesa > "$PK"

# ── Firmware ──
eval "$(sed -n '/^firmware_packages()/,/^}/p' "$T/tool")"; root() { return 0; }
printf 'usr/lib/firmware/rtl_nic/rtl8168h-2.fw non-free-firmware/firmware-realtek\nusr/lib/firmware/i915/tgl_dmc.bin non-free-firmware/firmware-intel-graphics\n' | gzip > "$T/cache/firmware-trixie.gz"
printf 'usr/lib/firmware/mediatek/WIFI_MT7902.bin non-free-firmware/firmware-mediatek\nusr/lib/firmware/rtl_nic/rtl8127a-1.fw.xz non-free-firmware/firmware-realtek\n' | gzip > "$T/cache/firmware-trixie-backports.gz"
mkdir -p "$T/lib/firmware/i915"; : > "$T/lib/firmware/i915/tgl_dmc.bin"
r=$(printf '%s\n' rtl_nic/rtl8168h-2.fw mediatek/WIFI_MT7902.bin rtl_nic/rtl8127a-1.fw i915/tgl_dmc.bin iwl-debug-yoyo.bin | firmware_packages | tr '\n' ' ')
is "missing files to packages" "$r" "firmware-realtek firmware-mediatek/trixie-backports firmware-realtek/trixie-backports "
printf 'usr/lib/firmware/intel/sof-ipc4/ptl/sof-ptl.ri          non-free-firmware/kernel/firmware-sof-signed\nusr/lib/firmware/mediatek/new.bin non-free-firmware/kernel/firmware-mediatek\n' | gzip > "$T/cache/firmware-forky.gz"
r=$(printf '%s\n' intel/sof-ipc4/ptl/sof-ptl.ri mediatek/new.bin | firmware_packages | tr '\n' ' ')
is "from Debian's next release only the sound firmware" "$r" "firmware-sof-signed/forky "
cat > "$T/klog" << 'X'
[    4.321000] sof-audio-pci-intel-ptl 0000:00:1f.3: SOF firmware and/or topology file not found.
[    4.321010] sof-audio-pci-intel-ptl 0000:00:1f.3: - ipc type 1 (Requested):
[    4.321020] sof-audio-pci-intel-ptl 0000:00:1f.3:  Firmware file: intel/sof-ipc4/ptl/sof-ptl.ri
[    4.321030] sof-audio-pci-intel-ptl 0000:00:1f.3:  Topology file: intel/sof-ipc4-tplg/sof-hda-generic.tplg
[    4.321040] sof-audio-pci-intel-mtl 0000:00:1f.3:  Topology file:     function topologies
X
# (only root searches for firmware: here the function alone)
eval "$(sed -n '/^find_firmware()/,/^}/p' "$T/tool")"
klog() { cat "$T/klog"; }; put() { printf '%s|%s|%s\n' "$1" "$4" "$5"; }; size_of() { :; }
is "the sound driver's own list" "$(find_firmware)" "missing|1 file(s) for hardware in this PC|firmware-sof-signed/forky"
: > "$T/klog"; is "no firmware missing" "$(find_firmware)" ""

# ── Commands ──
run --help | grep -q 'zyvon-driver check' && ok "--help" || bad "--help"
run nonsense >/dev/null; is "an unknown command" "$?" 2
run install 'a;b' >/dev/null; is "a bad name" "$?" 2

[ "$fails" -eq 0 ] && echo "all driver checks passed" || { echo "$fails FAILED"; exit 1; }
