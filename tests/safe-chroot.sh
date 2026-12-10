#!/bin/sh
# safe-chroot.sh <root> <command...>
#
# Enter a chroot SAFELY: device nodes are created INSIDE the target
# (the host /dev is never bind-mounted), only /proc and /sys are shared,
# and every mount created here is torn down on exit.
set -eu
R="$1"; shift
[ -d "$R" ] || { echo "no such dir: $R" >&2; exit 2; }

mkdir -p "$R/dev/pts" "$R/dev/shm" "$R/tmp"

# Tear down on ANY exit (set -e would otherwise skip the unmounts when the
# chrooted command fails, leaving /proc and /sys bound into the target).
cleanup() {
    for m in "$R/dev/pts" "$R/dev/shm" "$R/proc" "$R/sys"; do
        umount "$m" 2>/dev/null || umount -l "$m" 2>/dev/null || true
    done
}
trap cleanup EXIT INT TERM HUP

# Essential device nodes inside the target.
while IFS=' ' read -r name mode maj min; do
    [ -n "$name" ] || continue
    [ -e "$R/dev/$name" ] || mknod -m "$mode" "$R/dev/$name" c "$maj" "$min" 2>/dev/null || true
done <<'EOF'
null 666 1 3
zero 666 1 5
random 666 1 8
urandom 666 1 9
tty 666 5 0
console 600 5 1
EOF

mount -t devpts devpts "$R/dev/pts" -o gid=5,mode=620,ptmxmode=000 2>/dev/null || true
mount -t tmpfs -o mode=1777,nosuid,nodev tmpfs "$R/dev/shm" 2>/dev/null || true
mount --bind /proc "$R/proc" 2>/dev/null || true
mount --bind /sys "$R/sys" 2>/dev/null || true
rm -f "$R/etc/resolv.conf" 2>/dev/null || true
cp /etc/resolv.conf "$R/etc/resolv.conf" 2>/dev/null || true

rc=0
chroot "$R" "$@" || rc=$?
exit $rc
