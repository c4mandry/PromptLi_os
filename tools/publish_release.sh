#!/bin/sh
# Put a tested build on zyvon.download: copy the ISO + update payload into
# the live-served output/ dir, THEN switch the edition's manifest, so the
# site never points at a file that is not there yet.
#
#   tools/publish_release.sh [--update-only] <build-output-dir> [served-dir]
#
# --update-only: the new ISO stays off the site. Only the update payload is
# copied, so `sudo pkx -Syu` brings the new version, and the site goes on
# offering the ISO it has now: the manifest keeps that one's name, checksum
# and size, with its version and date as iso_version and iso_released_at.
#
# The served dir may be on the server that runs zyvon.download:
#   ZYVON_PUBLISH_HOST=ufi@server tools/publish_release.sh <out> /home/ufi/promptlix/PromptLi_os/output
# ($ZYVON_SSH replaces the plain `ssh` command, e.g. to add options.)
#
# Edition 1 → latest.json; edition N → latest-N.json (+ latest-<version>.json).
set -eu

UPDATE_ONLY=
if [ "${1:-}" = --update-only ]; then UPDATE_ONLY=1; shift; fi
OUT="${1:-}"
LIVE="${2:-$(cd "$(dirname "$0")/.." && pwd)/output}"
HOST="${ZYVON_PUBLISH_HOST:-}"
SSH="${ZYVON_SSH:-ssh}"
usage() { echo "usage: [ZYVON_PUBLISH_HOST=user@host] $0 [--update-only] <build-output-dir> [served-dir]" >&2; exit 1; }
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
if [ "$E" = 1 ]; then NAMES="latest.json"; else NAMES="latest-$E.json latest-$V.json"; fi
[ -f "$OUT/$UPD" ] || { echo "error: $UPD missing in $OUT" >&2; exit 1; }
[ "$(sha256sum "$OUT/$UPD" | cut -d' ' -f1)" = "$SHA" ] || { echo "error: payload sha256 does not match the manifest" >&2; exit 1; }
if [ -n "$UPDATE_ONLY" ]; then
    # The ISO on offer now, from the manifest that is live now.
    WORK=$(mktemp -d); trap 'rm -rf "$WORK"' EXIT
    live "cat '${NAMES%% *}'" > "$WORK/live.json" || { echo "error: no live manifest to take the ISO from" >&2; exit 1; }
    jq -s '.[0] + (.[1] | {iso_filename, iso_url, sha256, size_bytes,
            iso_version: (.iso_version // .version), iso_released_at: (.iso_released_at // .released_at)})' \
        "$M" "$WORK/live.json" > "$WORK/manifest.json"
    M="$WORK/manifest.json"
    ISO=$(jq -r .iso_filename "$M"); IV=$(jq -r .iso_version "$M")
    [ "$IV" != "$V" ] || { echo "error: the ISO of $V is already on offer" >&2; exit 1; }
    live "test -f '$ISO'" || { echo "error: the ISO on offer ($ISO) is not in $LIVE" >&2; exit 1; }
    FILES="$UPD"
else
    [ -f "$OUT/$ISO" ] || { echo "error: $ISO missing in $OUT" >&2; exit 1; }
    # The site shows the manifest's ISO sha256 for people to check the download.
    [ "$(sha256sum "$OUT/$ISO" | cut -d' ' -f1)" = "$(jq -r .sha256 "$M")" ] || { echo "error: ISO sha256 does not match the manifest" >&2; exit 1; }
    FILES="$ISO $UPD"
fi

# put <local-file> <name>: copy under a hidden name, then rename into place.
put() {
    if [ -n "$HOST" ]; then
        $SSH "$HOST" "cat > '$LIVE/.$2.part' && mv -f '$LIVE/.$2.part' '$LIVE/$2'" < "$1"
    else
        cp "$1" "$LIVE/.$2.part" && mv -f "$LIVE/.$2.part" "$LIVE/$2"
    fi
}

for f in $FILES; do
    put "$OUT/$f" "$f"
done
for f in $FILES; do
    want=$(sha256sum "$OUT/$f" | cut -d' ' -f1)
    got=$(live "sha256sum '$f'" | cut -d' ' -f1)
    [ "$want" = "$got" ] || { echo "error: copy of $f differs" >&2; exit 1; }
done

for n in $NAMES; do
    put "$M" "$n"
done
echo "published zyvon OS $V (edition $E) → ${HOST:+$HOST:}$LIVE: $FILES $NAMES${UPDATE_ONLY:+ (ISO on offer: still $IV)}"
