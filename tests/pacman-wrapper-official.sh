#!/bin/sh
# Official Arch packages that Debian and the AUR lack (lite-xl, ncspot, anki,
# pinta), checked offline with a fake curl and git as a normal user:
#   tests/pacman-wrapper-official.sh [path/to/pacman-wrapper]
#  * arch_official finds the package base and version in Arch's package search
#  * a name Arch does not have is not found
#  * a prebuilt package's AUR-only dependencies are built first (protonup-qt's
#    python-steam); mapped, library and already provided ones are not
#  * a dependency Arch ships itself without compiled code (ttf-carlito, asar)
#    comes from there, not from an AUR package that provides the name; one with
#    compiled code does not; and it never stops the app when it cannot be built
#  * upgrades ask Arch for the packages built from its PKGBUILDs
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

eval "$(sed -n '/^urlenc()/p; /^arch_official()/,/^aur_clone()/p' "$W" | sed '$d')"
eval "$(sed -n '/^aur_clone()/,/^}/p' "$W")"
AUR_URL="https://aur.example"
warn() { :; }
mkdir -p "$T/bin"
cat > "$T/bin/curl" <<'F'
#!/bin/sh
case "$*" in
  *name=ncspot*) echo '{"results":[{"pkgname":"ncspot","pkgbase":"ncspot","repo":"extra","arch":"x86_64","epoch":0,"pkgver":"1.5.0","pkgrel":"2"}]}' ;;
  *name=ttf-carlito*) echo '{"results":[{"pkgname":"ttf-carlito","pkgbase":"ttf-carlito","repo":"extra","arch":"any","epoch":1,"pkgver":"20230509","pkgrel":"2"}]}' ;;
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

[ "$(arch_official ncspot pkgbase)" = ncspot ] && ok "ncspot is an official package" || bad "ncspot"
[ "$(arch_official libfoo-split pkgbase)" = foo ] && ok "a split package gives its base" || bad "split base"
arch_official not-in-arch pkgbase >/dev/null && bad "an unknown name was found" || ok "an unknown name is not found"
arch_official 'a;b' pkgbase >/dev/null && bad "a bad name was asked" || ok "a bad name is refused"

[ "$(arch_official ncspot version) $(arch_official ttf-carlito version)" = "1.5.0-2 1:20230509-2" ] \
    && ok "versions, with an epoch when there is one" || bad "versions"
arch_official ncspot pkgbase any >/dev/null && bad "compiled code counted as none" || ok "a compiled package is not \"any\""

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
resolve_runtime() { case "$1" in python-requests) echo python3-requests ;; *) return 1 ;; esac; }
aur_side_provides() { return 1; }
work_init() { :; }; work_cleanup() { :; }; log() { :; }
aur_provider() { case "$1" in python-steam|python-gone) printf '%s' "$1" ;; *) return 1 ;; esac; }
gone_runtime() { [ "$1" = python-gone ]; }
aur_install() { echo "$* asdeps=$PACMAN_ASDEPS" >> "$T/built"; }
PACMAN_ASDEPS=0; : > "$T/built"
chaotic_aur_deps "$T/x.pkg.tar.zst"
[ "$(cat "$T/built")" = "python-steam asdeps=1" ] && [ "$PACMAN_ASDEPS" = 0 ] \
    && ok "only the AUR-only dependency is built, as a dependency" || bad "chaotic deps built: $(cat "$T/built")"

# plan_dep: who provides a dependency Debian does not have.
eval "$(sed -n '/^plan_dep()/,/^}/p; /^optional_base()/,/^}/p; /^aur_outdated()/,/^}/p' "$W")"
rm -rf "$WORK"; mkdir -p "$WORK/info"; : > "$WORK/official"; : > "$WORK/wanted"; : > "$T/plan"
resolve_runtime() { [ "$1" = boost-libs ]; }; gone_runtime() { return 1; }
aur_provider() { case "$1" in ttf-carlito) echo ttf-google-fonts-git ;; ncspot) echo ncspot-git ;; tool) echo tool-bin ;; boost-libs) echo boost-git ;; *) return 1 ;; esac; }
aur_plan() { echo "$1 $2" >> "$T/plan"; [ "$1" != broken ]; }
NO_AUR_DEPS=0
plan_dep 'ttf-carlito' runtime; plan_dep ncspot runtime; plan_dep tool runtime; plan_dep nothing-at-all runtime
plan_dep boost-libs runtime    # known, nothing to install by name
[ "$(tr '\n' ',' < "$T/plan")" = "ttf-carlito dep,ncspot-git dep,tool-bin dep," ] \
    && ok "a font from Arch itself, compiled packages from the AUR" || bad "planned: $(cat "$T/plan")"
[ "$(cat "$WORK/official")" = ttf-carlito ] && [ -s "$WORK/info/ttf-carlito" ] \
    && ok "its PKGBUILD is Arch's" || bad "official: $(cat "$WORK/official")"
echo "ttf-carlito ttf-carlito dep" > "$WORK/wanted"; echo ncspot >> "$WORK/official"
echo "ncspot ncspot explicit" >> "$WORK/wanted"
optional_base ttf-carlito && ! optional_base ncspot && ! optional_base some-aur-base \
    && ok "only such a dependency may fail to build" || bad "optional_base"

# Upgrades: ncspot came from Arch, yay from the AUR, oldfont from the AUR
# (and is gone from there: nobody is asked).
AUR_META="$T/meta"; mkdir -p "$AUR_META"
for i in "ncspot 1.4.0-1 arch" "yay 12.0.0-1 aur" "oldfont 1-1 aur"; do
    set -- $i; printf 'pkgname = %s\npkgver = %s\norigin = %s\n' "$1" "$2" "$3" > "$AUR_META/$1.PKGINFO"
done
aur_installed_list() { echo ncspot; echo yay; echo oldfont; }
aur_get() { echo '{"results":[{"Name":"yay","Version":"12.0.0-1"}]}'; }
pkg_installed() { :; }; deb_version() { echo "$1"; }
aur_installed_version() { sed -n 's/^pkgver = //p' "$AUR_META/$1.PKGINFO"; }
vercmp() { dpkg --compare-versions "$1" lt "$2" && echo -1 || echo 0; }
[ "$(aur_outdated)" = "ncspot 1.4.0-1 1.5.0-2" ] && ok "Arch is asked for the version of its own packages" || bad "outdated: $(aur_outdated)"

[ "$fails" -eq 0 ] && echo "all ok" || { echo "$fails FAILED"; exit 1; }
