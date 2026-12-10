#!/bin/sh
# Put a tested build on zyvon.download: copy the ISO + update payload into
# the live-served output/ dir, THEN switch the edition's manifest, so the
# site never points at a file that is not there yet.
#
#   tools/publish_release.sh <build-output-dir> [served-dir]
#
# Edition 1 → latest.json; edition N → latest-N.json (+ latest-<version>.json).
set -eu

OUT="$1"
LIVE="${2:-$(cd "$(dirname "$0")/.." && pwd)/output}"
# Edition 1 builds write latest.json, edition N builds latest-N.json.
M="$OUT/latest.json"
[ -f "$M" ] || M=$(ls "$OUT"/latest-[0-9].json 2>/dev/null | head -1)
[ -n "$M" ] && [ -f "$M" ] && [ -d "$LIVE" ] || { echo "usage: $0 <build-output-dir> [served-dir]" >&2; exit 1; }

V=$(jq -r .version "$M"); E=$(jq -r '.edition // 1' "$M")
ISO=$(jq -r .iso_filename "$M"); UPD=$(jq -r .update_filename "$M")
SHA=$(jq -r .update_sha256 "$M")
[ "${V%%.*}" = "$E" ] || { echo "error: version $V does not belong to edition $E" >&2; exit 1; }
[ -f "$OUT/$ISO" ] && [ -f "$OUT/$UPD" ] || { echo "error: $ISO or $UPD missing in $OUT" >&2; exit 1; }
[ "$(sha256sum "$OUT/$UPD" | cut -d' ' -f1)" = "$SHA" ] || { echo "error: payload sha256 does not match the manifest" >&2; exit 1; }

for f in "$ISO" "$UPD"; do
    cp "$OUT/$f" "$LIVE/.$f.part" && mv -f "$LIVE/.$f.part" "$LIVE/$f"
done
cmp -s "$OUT/$UPD" "$LIVE/$UPD" || { echo "error: copy of $UPD differs" >&2; exit 1; }

if [ "$E" = 1 ]; then NAMES="latest.json"; else NAMES="latest-$E.json latest-$V.json"; fi
for n in $NAMES; do
    cp "$M" "$LIVE/.$n.part" && mv -f "$LIVE/.$n.part" "$LIVE/$n"
done
echo "published zyvon OS $V (edition $E) → $LIVE: $ISO, $UPD, $NAMES"
