#!/bin/sh
# Official Arch packages that Debian and the AUR lack (lite-xl, ncspot, anki,
# pinta), checked offline with a fake curl and git as a normal user:
#   tests/pacman-wrapper-official.sh [path/to/pacman-wrapper]
#  * arch_official_base finds the package base in Arch's package search
#  * a name Arch does not have is not found
#  * a prebuilt package's AUR-only dependencies are built first (protonup-qt's
#    python-steam); mapped, library and already provided ones are not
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

# A prebuilt package with five dependencies: one AUR-only, the rest not.
eval "$(sed -n '/^chaotic_aur_deps()/,/^}/p' "$W")"
cat > "$T/bin/bsdtar" <<'F'
#!/bin/sh
printf 'depend = python-steam>=2\ndepend = python-requests\ndepend = libfoo.so=1-64\ndepend = sh\ndepend = python-gone\n'
F
chmod +x "$T/bin/bsdtar"
resolve_runtime() { case "$1" in python-requests) echo python3-requests ;; esac; }
aur_side_provides() { return 1; }
work_init() { :; }; work_cleanup() { :; }; log() { :; }
aur_provider() { case "$1" in python-steam|python-gone) printf '%s' "$1" ;; *) return 1 ;; esac; }
gone_runtime() { [ "$1" = python-gone ]; }
aur_install() { echo "$* asdeps=$PACMAN_ASDEPS" >> "$T/built"; }
PACMAN_ASDEPS=0; : > "$T/built"
chaotic_aur_deps "$T/x.pkg.tar.zst"
[ "$(cat "$T/built")" = "python-steam asdeps=1" ] && [ "$PACMAN_ASDEPS" = 0 ] \
    && ok "only the AUR-only dependency is built, as a dependency" || bad "chaotic deps built: $(cat "$T/built")"

[ "$fails" -eq 0 ] && echo "all ok" || { echo "$fails FAILED"; exit 1; }
