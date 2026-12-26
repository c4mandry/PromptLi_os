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
#  * a tool only Arch has comes ready-made; a library for a ready-made
#    program needs nothing (it is packed with it)
#  * Arch's own package is installed, marked as Arch's, tried with Debian's
#    Python modules, and taken away again when it cannot start
#  * upgrades ask Arch for the packages built from its PKGBUILDs, and
#    install Arch's newer package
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

# What kind of package Arch's is (pkx reads Arch's lists; here a fake).
cat > "$T/bin/pkx" <<'F'
#!/bin/sh
[ "$1" = lib ] || exit 1
case "$2 $3" in
    "arch-info ncspot") printf 'base ncspot\nprograms 1\nlibraries 0\n' ;;
    "arch-info ttf-carlito") printf 'base ttf-carlito\nprograms 0\nlibraries 0\n' ;;
    "arch-info libonly") printf 'base libonly\nprograms 0\nlibraries 2\n' ;;
    "arch-info seatd") printf 'base seatd\nprograms 1\nlibraries 1\n' ;;
    "arch-get ncspot"|"arch-get pyapp") echo "$PKXFILE" ;;
    *) exit 1 ;;
esac
F
chmod +x "$T/bin/pkx"; export PKXFILE="$T/x.pkg.tar.zst"; : > "$PKXFILE"
eval "$(sed -n '/^official_prebuilt()/,/^}/p; /^python_starts()/,/^}/p; /^official_kind()/,/^}/p; /^official_dep()/,/^}/p' "$W")"
OFFICIAL_SEEN=""
real_official=$(sed -n '/^arch_official()/,/^}/p' "$W")
arch_official() { case "$1" in ncspot|ttf-carlito|libonly|seatd) echo x ;; *) return 1 ;; esac; }
[ "$(official_kind ncspot) $(official_kind ttf-carlito) $(official_kind libonly) $(official_kind seatd)" = "tool tool libraries both" ] \
    && ! official_kind nowhere && ! official_kind '../x' && ok "tools, data, libraries and both are told apart" || bad "official_kind"
eval "$real_official"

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
[ "$(cat "$T/plan")" = "tool-bin dep" ] && [ "$(tr '\n' ',' < "$WORK/prebuilt")" = "ttf-carlito,ncspot," ] \
    && ok "Arch's own font and program come ready-made, before the AUR's" || bad "planned: $(cat "$T/plan") / $(cat "$WORK/prebuilt")"
real_kind=$(sed -n '/^official_kind()/,/^}/p' "$W"); official_kind() { echo libraries; }
: > "$T/plan"; : > "$WORK/prebuilt"; plan_dep somelib runtime
[ ! -s "$T/plan" ] && [ ! -s "$WORK/prebuilt" ] && ok "a library for a ready-made program needs nothing" || bad "library: $(cat "$T/plan")"
# (pkx cannot say: a font still comes from Arch's PKGBUILD)
official_kind() { return 1; }; : > "$T/plan"; : > "$WORK/official"; plan_dep ttf-carlito runtime
[ "$(cat "$T/plan")" = "ttf-carlito dep" ] && [ "$(cat "$WORK/official")" = ttf-carlito ] && [ -s "$WORK/info/ttf-carlito" ] \
    && ok "without pkx the font is made from Arch's PKGBUILD" || bad "official: $(cat "$WORK/official")"
eval "$real_kind"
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

# Arch's own package: installed, marked, and tried.
protected_pkg() { [ "$1" = bash ]; }; deb_name() { echo "$1"; }; deb_installed() { return 1; }
chaotic_aur_deps() { :; }; OFFICIAL_SEEN=""; AUR_LIST="$T/aurlist"; : > "$T/apt"
install_arch_archive() { echo "$2" > "$T/how"; printf 'reason = %s\n' "$2" >> "$AUR_META/$_as.PKGINFO"; echo "$_as" >> "$AUR_LIST"; }
apt_do() { echo "$*" >> "$T/apt"; }
python_starts() { return 0; }
_as=ncspot; : > "$AUR_META/ncspot.PKGINFO"
official_prebuilt ncspot explicit && grep -qx 'origin = arch' "$AUR_META/ncspot.PKGINFO" && [ ! -s "$T/apt" ] \
    && ok "Arch's package is installed and marked as Arch's" || bad "official_prebuilt"
official_prebuilt bash explicit && bad "a base package was replaced" || ok "a base package is never replaced"
python_starts() { return 1; }; _as=pyapp
official_prebuilt pyapp explicit && bad "a program that cannot start was kept" \
    || { grep -q 'purge pyapp' "$T/apt" && ! grep -qx pyapp "$AUR_LIST" && [ ! -e "$AUR_META/pyapp.PKGINFO" ]; } \
    && ok "one that cannot start is taken away again" || bad "leftovers: $(cat "$T/apt" "$AUR_LIST")"
: > "$T/apt"; official_prebuilt pyapp explicit upgrade || [ -s "$T/apt" ] \
    && bad "an upgrade removed the program" || ok "an upgrade never removes it"

# python_starts: only the import lines of the commands run.
eval "$(sed -n '/^python_starts()/,/^}/p' "$W")"
warn() { echo "$*" >> "$T/warned"; }; : > "$T/warned"
printf '#!/usr/bin/python3\nimport sys\nfrom json import loads\nopen("%s/ran", "w")\nsys.exit(main())\n' "$T" > "$T/good"
printf '#!/usr/bin/python3\nimport sys\nfrom json import no_such_thing\n' > "$T/broken"
dpkg() { echo "/usr/bin/$1"; }; WHICH=good
fake=$(sed -n '/^python_starts()/,/^}/p' "$W" | sed "s|\$(dpkg -L .*); do|\$T/\$WHICH; do|; s|runuser -u \"\$BUILD_USER\" -- ||")
eval "$fake"
python_starts x && [ ! -e "$T/ran" ] && ok "a Python program whose modules fit" || bad "good program: $(cat "$T/warned")"
WHICH=broken; python_starts x && bad "missing name not seen" || { grep -q 'no_such_thing' "$T/warned" && ok "one whose modules are too old is noticed, with the reason"; }

[ "$fails" -eq 0 ] && echo "all ok" || { echo "$fails FAILED"; exit 1; }
