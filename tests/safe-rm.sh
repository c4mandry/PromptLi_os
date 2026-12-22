#!/bin/sh
# safe-rm.sh <dir>
#
# Remove a directory that may contain leftover mounts. Unmounts everything
# under it first, refuses to run while any mount remains, and only ever
# deletes files on one filesystem (never recursing into a live mount).
set -eu
D="$1"
[ -n "$D" ] || exit 2
[ "$D" != "/" ] || { echo "refusing to delete /" >&2; exit 2; }
# findmnt prints absolute, resolved paths.
R=$(realpath -m -- "$D")
[ "$R" != "/" ] || { echo "refusing to delete /" >&2; exit 2; }

# Mounts at or below $R: the path itself or "$R/...". A sibling whose name
# only starts the same (/var/tmp/edtest2 for /var/tmp/edtest) is not ours:
# it may be another test run's chroot.
mounts_below() {
    findmnt -rn -o TARGET 2>/dev/null | awk -v d="$R" '$0 == d || index($0, d "/") == 1'
}

for m in $(mounts_below | sort -r); do
    umount "$m" 2>/dev/null || umount -l "$m" 2>/dev/null || true
done

if [ -n "$(mounts_below)" ]; then
    echo "refusing: mounts remain under $D" >&2
    mounts_below >&2
    exit 1
fi
rm -rf --one-file-system "$D"
echo "removed $D"
