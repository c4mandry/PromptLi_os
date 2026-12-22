#!/bin/sh
# Put a tested build on zyvon.download: copy the ISO + update payload into
# the live-served output/ dir, THEN switch the edition's manifest, so the
# site never points at a file that is not there yet.
#
#   tools/publish_release.sh <build-output-dir> [served-dir]
#
# The served dir may be on the server that runs zyvon.download:
#   ZYVON_PUBLISH_HOST=ufi@server tools/publish_release.sh <out> /home/ufi/promptlix/PromptLi_os/output
# ($ZYVON_SSH replaces the plain `ssh` command, e.g. to add options.)
#
# Edition 1 → latest.json; edition N → latest-N.json (+ latest-<version>.json).
set -eu

OUT="${1:-}"
LIVE="${2:-$(cd "$(dirname "$0")/.." && pwd)/output}"
HOST="${ZYVON_PUBLISH_HOST:-}"
SSH="${ZYVON_SSH:-ssh}"
usage() { echo "usage: [ZYVON_PUBLISH_HOST=user@host] $0 <build-output-dir> [served-dir]" >&2; exit 1; }
# Edition 1 builds write latest.json, edition N builds latest-N.json.
M="$OUT/latest.json"
[ -f "$M" ] || M=$(ls "$OUT"/latest-[0-9].json 2>/dev/null | head -1)
[ -n "$M" ] && [ -f "$M" ] || usage

# Run a command in the served dir (here, or on $HOST).
live() {
    if [ -n "$HOST" ]; then $SSH "$HOST" "cd '$LIVE' && $1"; else (cd "$LIVE" && sh -c "$1"); fi
}
live true 2>/dev/null || { echo "error: served dir $LIVE not found${HOST:+ on $HOST}" >&2; usage; }

V=$(jq -r .version "$M"); E=$(jq -r '.edition // 1' "$M")
ISO=$(jq -r .iso_filename "$M"); UPD=$(jq -r .update_filename "$M")
SHA=$(jq -r .update_sha256 "$M")
[ "${V%%.*}" = "$E" ] || { echo "error: version $V does not belong to edition $E" >&2; exit 1; }
[ -f "$OUT/$ISO" ] && [ -f "$OUT/$UPD" ] || { echo "error: $ISO or $UPD missing in $OUT" >&2; exit 1; }
[ "$(sha256sum "$OUT/$UPD" | cut -d' ' -f1)" = "$SHA" ] || { echo "error: payload sha256 does not match the manifest" >&2; exit 1; }
# The site shows the manifest's ISO sha256 for people to check the download.
[ "$(sha256sum "$OUT/$ISO" | cut -d' ' -f1)" = "$(jq -r .sha256 "$M")" ] || { echo "error: ISO sha256 does not match the manifest" >&2; exit 1; }

# put <local-file> <name>: copy under a hidden name, then rename into place.
put() {
    if [ -n "$HOST" ]; then
        $SSH "$HOST" "cat > '$LIVE/.$2.part' && mv -f '$LIVE/.$2.part' '$LIVE/$2'" < "$1"
    else
        cp "$1" "$LIVE/.$2.part" && mv -f "$LIVE/.$2.part" "$LIVE/$2"
    fi
}

for f in "$ISO" "$UPD"; do
    put "$OUT/$f" "$f"
done
for f in "$ISO" "$UPD"; do
    want=$(sha256sum "$OUT/$f" | cut -d' ' -f1)
    got=$(live "sha256sum '$f'" | cut -d' ' -f1)
    [ "$want" = "$got" ] || { echo "error: copy of $f differs" >&2; exit 1; }
done

if [ "$E" = 1 ]; then NAMES="latest.json"; else NAMES="latest-$E.json latest-$V.json"; fi
for n in $NAMES; do
    put "$M" "$n"
done
echo "published zyvon OS $V (edition $E) → ${HOST:+$HOST:}$LIVE: $ISO, $UPD, $NAMES"
