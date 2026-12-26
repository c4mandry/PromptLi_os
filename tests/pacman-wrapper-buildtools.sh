#!/bin/sh
# The Arch build tools the pacman wrapper supplies to PKGBUILDs (Debian has
# neither), checked offline as a normal user:
#   tests/pacman-wrapper-buildtools.sh [path/to/pacman-wrapper]
#  * gendesk writes <pkgname>.desktop from its options (netbeans-bin, …)
#  * gendesk without options reads pkgname/pkgdesc from ../PKGBUILD
#  * arch-meson is meson setup with Arch's defaults
#  * packages that need Node only for the build get a current one
set -u
W="${1:-$(dirname "$0")/../tools/pacman-wrapper}"
T=$(mktemp -d) || exit 1
trap 'rm -rf "$T"' EXIT
fails=0
ok()  { echo "ok   $1"; }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }

# The function that writes them, taken from the wrapper (it ends where the
# next function starts: the scripts it writes contain lines with "}").
eval "$(sed -n '/^archcompat_tools()/,/^archcompat_refresh()/p' "$W" | sed '$d')"
ARCHCOMPAT="$T/compat" archcompat_tools
G="$T/compat/bin/gendesk"
[ -x "$G" ] && [ -x "$T/compat/bin/arch-meson" ] && ok "both tools are written" || bad "tools missing"

# Node: a current one only for packages that need it just to be built.
eval "$(sed -n '/^srcinfo_get()/,/^}/p; /^node_makedep()/,/^}/p; /^runs_on_node()/p' "$W")"
WORK="$T/work"; mkdir -p "$WORK/build/app" "$WORK/build/tool"; : > "$WORK/node"
printf 'pkgbase = app\n\tmakedepends = npm\n\tdepends = electron45\n\npkgname = app\n' > "$WORK/build/app/.SRCINFO"
printf 'pkgbase = tool\n\tmakedepends = npm\n\tdepends = nodejs>=20\n\npkgname = tool\n' > "$WORK/build/tool/.SRCINFO"
node_makedep "$WORK/build/app" app 'npm>=9' && ! node_makedep "$WORK/build/app" app python \
    && ! node_makedep "$WORK/build/tool" tool npm && [ "$(cat "$WORK/node")" = app ] \
    && ok "an app that only builds with Node gets the current one, one that runs on it Debian's" \
    || bad "node: $(cat "$WORK/node")"

# A PKGBUILD that names them by their full path (anki) gets ours.
eval "$(sed -n '/^node_paths()/,/^}/p' "$W")"
mkdir -p "$T/nb"; for i in node yarn; do printf '#!/bin/sh\n' > "$T/nb/$i"; chmod +x "$T/nb/$i"; done
printf 'export YARN_BINARY=/usr/bin/yarn\nexport N="/usr/bin/node" X=/usr/bin/node-gyp P=/usr/bin/pnpm\n' > "$T/PB"
node_paths "$T/PB" "$T/nb"
[ "$(cat "$T/PB")" = "export YARN_BINARY=$T/nb/yarn
export N=\"$T/nb/node\" X=/usr/bin/node-gyp P=/usr/bin/pnpm" ] \
    && ok "a PKGBUILD's /usr/bin/yarn becomes ours, other names stay" || bad "node_paths: $(cat "$T/PB")"

mkdir -p "$T/pkg/src"
printf 'pkgname=(netbeans-bin)\npkgdesc="Integrated development environment"\n' > "$T/pkg/PKGBUILD"
cd "$T/pkg/src" || exit 1
if "$G" -f -n --pkgname "foo-bin" --pkgdesc "Foo thing" --name="Foo App" \
        --exec "/opt/foo/foo %U" --categories 'Development;IDE;' --terminal; then
    d=$(cat foo-bin.desktop)
    case "$d" in
        "[Desktop Entry]"*) ok "gendesk writes foo-bin.desktop" ;;
        *) bad "gendesk output: $d" ;;
    esac
    for want in "Name=Foo App" "Comment=Foo thing" "Exec=/opt/foo/foo %U" "Icon=foo" \
            "Terminal=true" "Categories=Development;IDE;"; do
        printf '%s\n' "$d" | grep -qxF "$want" && ok "gendesk: $want" || bad "gendesk lacks '$want': $d"
    done
else
    bad "gendesk with options failed"
fi
if "$G" -f -n && [ -f netbeans-bin.desktop ]; then
    d=$(cat netbeans-bin.desktop)
    printf '%s\n' "$d" | grep -qx "Name=Netbeans" && printf '%s\n' "$d" | grep -qx "Exec=netbeans" \
        && printf '%s\n' "$d" | grep -qx "Comment=Integrated development environment" \
        && ok "gendesk reads ../PKGBUILD" || bad "gendesk from PKGBUILD: $d"
else
    bad "gendesk without options failed"
fi
grep -q 'exec meson setup --prefix /usr' "$T/compat/bin/arch-meson" && sh -n "$T/compat/bin/arch-meson" \
    && ok "arch-meson runs meson setup with Arch's defaults" || bad "arch-meson"

[ "$fails" -eq 0 ] && echo "all build tool checks passed" || echo "$fails build tool check(s) failed"
[ "$fails" -eq 0 ]
