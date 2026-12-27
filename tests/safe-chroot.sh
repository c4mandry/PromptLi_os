#!/bin/sh
# safe-chroot.sh <root> <command...>
#
# Enter a chroot SAFELY: device nodes are created INSIDE the target
# (the host /dev is never bind-mounted), only /sys is shared, and every
# mount created here is torn down on exit.
#
# The command gets its own process list (PID namespace) and its own /proc:
# it can neither see nor signal the host's processes. Without that, a
# "pkill -u zyvon" in the chroot (uid 1000) kills everything uid 1000 runs
# on the host. Whatever the command leaves running ends with it.
set -eu
R="$1"; shift
[ -d "$R" ] || { echo "no such dir: $R" >&2; exit 2; }

mkdir -p "$R/dev/pts" "$R/dev/shm" "$R/proc" "$R/sys" "$R/tmp"

# Tear down on ANY exit (set -e would otherwise skip the unmounts when the
# chrooted command fails, leaving /sys bound into the target).
cleanup() {
    for m in "$R/dev/pts" "$R/dev/shm" "$R/sys"; do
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
mount --bind /sys "$R/sys" 2>/dev/null || true
rm -f "$R/etc/resolv.conf" 2>/dev/null || true
cp /etc/resolv.conf "$R/etc/resolv.conf" 2>/dev/null || true

rc=0
# Process 1 of the new list stays outside the chroot: programs compare their
# root with its root to see that they run in a chroot. With the command itself
# as process 1, systemctl took the test root for a booted system and package
# scripts failed ("Failed to connect to system scope bus": beszel-agent).
unshare --pid --fork --kill-child --mount-proc="$R/proc" \
    sh -c 'r=$1; shift; chroot "$r" "$@"; exit $?' sh "$R" "$@" || rc=$?
exit $rc
