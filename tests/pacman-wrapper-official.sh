#!/bin/sh
# Official Arch packages that Debian and the AUR lack (lite-xl, ncspot, anki,
# pinta), checked offline with a fake curl and git as a normal user:
#   tests/pacman-wrapper-official.sh [path/to/pacman-wrapper]
#  * arch_official_base finds the package base in Arch's package search
#  * a name Arch does not have is not found
#  * aur_clone takes an official base from Arch's own PKGBUILD repository,
#    an AUR base from the AUR
set -u
W="${1:-$(dirname "$0")/../tools/pacman-wrapper}"
command -v jq >/dev/null 2>&1 || { echo "SKIP: needs jq"; exit 0; }
T=$(mktemp -d) || exit 1
trap 'rm -rf "$T"' EXIT
fails=0
ok()  { echo "ok   $1"; }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }

eval "$(sed -n '/^urlenc()/p; /^arch_official_base()/,/^aur_clone()/p' "$W" | sed '$d')"
eval "$(sed -n '/^aur_clone()/,/^}/p' "$W")"
AUR_URL="https://aur.example"
warn() { :; }
mkdir -p "$T/bin"
cat > "$T/bin/curl" <<'F'
#!/bin/sh
case "$*" in
  *name=ncspot*) echo '{"results":[{"pkgname":"ncspot","pkgbase":"ncspot","repo":"extra"}]}' ;;
  *name=libfoo-split*) echo '{"results":[{"pkgname":"libfoo-split","pkgbase":"foo","repo":"extra"}]}' ;;
  *) echo '{"results":[]}' ;;
esac
F
cat > "$T/bin/git" <<'F'
#!/bin/sh
# git clone -q --depth 1 <url> <dir>
for a; do u=$d; d=$a; done
echo "$u" >> "$GITLOG"
mkdir -p "$d"; : > "$d/PKGBUILD"
F
chmod +x "$T/bin/curl" "$T/bin/git"
PATH="$T/bin:$PATH"; GITLOG="$T/git.log"; export GITLOG
ZYVON_OFFLINE=0

[ "$(arch_official_base ncspot)" = ncspot ] && ok "ncspot is an official package" || bad "ncspot"
[ "$(arch_official_base libfoo-split)" = foo ] && ok "a split package gives its base" || bad "split base"
arch_official_base not-in-arch >/dev/null && bad "an unknown name was found" || ok "an unknown name is not found"
arch_official_base 'a;b' >/dev/null && bad "a bad name was asked" || ok "a bad name is refused"

WORK="$T/work"; mkdir -p "$WORK"; echo ncspot > "$WORK/official"
BUILD_USER=""
aur_clone ncspot "$T/d1" && aur_clone yay "$T/d2"
[ "$(sed -n 1p "$GITLOG")" = "https://gitlab.archlinux.org/archlinux/packaging/packages/ncspot.git" ] \
    && ok "an official base is cloned from Arch's PKGBUILD repository" || bad "official clone: $(cat "$GITLOG")"
[ "$(sed -n 2p "$GITLOG")" = "https://aur.example/yay.git" ] \
    && ok "an AUR base is cloned from the AUR" || bad "AUR clone: $(cat "$GITLOG")"

[ "$fails" -eq 0 ] && echo "all ok" || { echo "$fails FAILED"; exit 1; }
