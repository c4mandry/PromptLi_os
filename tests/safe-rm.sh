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

for m in $(findmnt -rn -o TARGET 2>/dev/null | grep -F "$D" | sort -r); do
    umount "$m" 2>/dev/null || umount -l "$m" 2>/dev/null || true
done

if [ -n "$(findmnt -rn -o TARGET 2>/dev/null | grep -F "$D")" ]; then
    echo "refusing: mounts remain under $D" >&2
    findmnt -rn -o TARGET | grep -F "$D" >&2
    exit 1
fi
rm -rf --one-file-system "$D"
echo "removed $D"
