#!/bin/sh
# Library checks of the pacman wrapper's .deb conversion, on fake packages:
#   tests/pacman-wrapper-libs.sh [path/to/pacman-wrapper]
# Needs gcc and dpkg-shlibdeps (dpkg-dev); runs as a normal user, offline.
#  * a program that needs a library no Debian package has is refused
#    (prebuilt for a newer Arch: paru-bin needs libalpm.so.16, libssl.so.4)
#  * a plugin library that needs one is only warned about
#  * a program built for a newer glibc than this system's is refused, and
#    so is one whose bundled libraries (the ones it loads) are
#  * a library bundled in the package counts as present
#  * one missing library does not cost the other files their dependencies
#  * an unsubstituted "(= ${binary:Version})" from a symbols file is dropped
#  * a library named as a dependency maps to the Debian package shipping it
#  * GObject typelibs and PySide modules the code imports become dependencies
#  * an Arch Python package maps to Debian by the module it installs
#  * a library only 32-bit files need never refuses a package
set -u
W="${1:-$(dirname "$0")/../tools/pacman-wrapper}"
command -v gcc >/dev/null 2>&1 && command -v dpkg-shlibdeps >/dev/null 2>&1 || {
    echo "SKIP: needs gcc and dpkg-shlibdeps"; exit 0; }
T=$(mktemp -d) || exit 1
trap 'rm -rf "$T"' EXIT
fails=0
ok()  { echo "ok   $1"; }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }

# A library with a soname nothing on this system ships, and its users.
mkdir -p "$T/lib"
printf 'int zt_answer(void) { return 42; }\n' > "$T/lib.c"
gcc -shared -fPIC -Wl,-soname,libzyvontest.so.9 -o "$T/lib/libzyvontest.so.9" "$T/lib.c" || exit 1
ln -s libzyvontest.so.9 "$T/lib/libzyvontest.so"
printf 'int zt_answer(void);\nint main(void) { return zt_answer() == 42 ? 0 : 1; }\n' > "$T/prog.c"
printf 'int zt_answer(void);\nint zt_plugin(void) { return zt_answer(); }\n' > "$T/plugin.c"
printf 'int main(void) { return 0; }\n' > "$T/plain.c"

check() {   # check <tree> -> sets RC and OUT
    OUT=$(ZYVON_OFFLINE=1 sh "$W" --zyvon-check-libs "$1" "$(basename "$1")" 2>&1); RC=$?
}

# 1. A program needing the missing library (+ a normal program): refused,
#    and the normal program still gets its libc6 dependency computed.
P="$T/pkg-prog"; mkdir -p "$P/usr/bin"
gcc -o "$P/usr/bin/prog" "$T/prog.c" -L"$T/lib" -lzyvontest || exit 1
gcc -o "$P/usr/bin/plain" "$T/plain.c" || exit 1
check "$P"
[ "$RC" -eq 1 ] && ok "program with a missing library is refused" || bad "program with a missing library is refused (rc=$RC): $OUT"
printf '%s\n' "$OUT" | grep -q "missing: libzyvontest.so.9 elf64-x86-64 .*/usr/bin/prog" \
    && ok "the missing library and its program are named" || bad "missing library named: $OUT"
printf '%s\n' "$OUT" | grep -q 'cannot run on this system: it needs libzyvontest.so.9' \
    && ok "the refusal says why" || bad "refusal message: $OUT"
printf '%s\n' "$OUT" | grep -q '^depends: .*libc6' \
    && ok "the other files keep their library dependencies" || bad "libc6 kept: $OUT"

# 2. Only a plugin needs it: installed, with a warning.
P="$T/pkg-plugin"; mkdir -p "$P/usr/bin" "$P/usr/lib/thing/plugins"
gcc -o "$P/usr/bin/plain" "$T/plain.c" || exit 1
gcc -shared -fPIC -o "$P/usr/lib/thing/plugins/libzt-plugin.so" "$T/plugin.c" -L"$T/lib" -lzyvontest || exit 1
check "$P"
[ "$RC" -eq 0 ] && ok "a plugin with a missing library is not refused" || bad "plugin not refused (rc=$RC): $OUT"
printf '%s\n' "$OUT" | grep -q 'libzyvontest.so.9 is not in Debian' \
    && ok "the plugin's missing library is warned about" || bad "plugin warning: $OUT"

# 2b. A bundled helper program (not a command, not the app itself) needs
#     it: warned about, not refused (arduino-ide-bin ships such helpers).
P="$T/pkg-helper"; mkdir -p "$P/usr/bin" "$P/opt/app/resources/tools"
gcc -o "$P/opt/app/app" "$T/plain.c" || exit 1
ln -s /opt/app/app "$P/usr/bin/app"
gcc -o "$P/opt/app/resources/tools/helper" "$T/prog.c" -L"$T/lib" -lzyvontest || exit 1
check "$P"
[ "$RC" -eq 0 ] && ok "a bundled helper with a missing library is not refused" || bad "helper not refused (rc=$RC): $OUT"

# 2c. The app's own binary in /opt, reached through a /usr/bin symlink:
#     refused.
P="$T/pkg-optapp"; mkdir -p "$P/usr/bin" "$P/opt/optapp"
gcc -o "$P/opt/optapp/optapp-real" "$T/prog.c" -L"$T/lib" -lzyvontest || exit 1
ln -s ../../opt/optapp/optapp-real "$P/usr/bin/optapp"
check "$P"
[ "$RC" -eq 1 ] && ok "an /opt app behind a /usr/bin symlink is refused" || bad "/opt app refused (rc=$RC): $OUT"

# 2d. ... or behind a launcher script in /usr/bin: refused.
P="$T/pkg-script"; mkdir -p "$P/usr/bin" "$P/opt/scriptapp/bin"
gcc -o "$P/opt/scriptapp/bin/real" "$T/prog.c" -L"$T/lib" -lzyvontest || exit 1
printf '#!/bin/sh\nexec /opt/scriptapp/bin/real "$@"\n' > "$P/usr/bin/scriptapp"; chmod +x "$P/usr/bin/scriptapp"
check "$P"
[ "$RC" -eq 1 ] && ok "an /opt app behind a launcher script is refused" || bad "launcher-script app refused (rc=$RC): $OUT"

# 2e. /opt/<app>/bin/<program>, started by a launcher that names it only
#     through variables (wemeet-bin): it is the app, so it is refused.
P="$T/pkg-optbin"; mkdir -p "$P/usr/bin" "$P/opt/optbin/bin"
gcc -o "$P/opt/optbin/bin/optbinapp" "$T/prog.c" -L"$T/lib" -lzyvontest || exit 1
printf '#!/bin/sh\nD=/opt/optbin\nexec "$D/bin/optbinapp" "$@"\n' > "$P/usr/bin/optbin"; chmod +x "$P/usr/bin/optbin"
check "$P"
[ "$RC" -eq 1 ] && ok "an /opt/<app>/bin program is refused" || bad "opt bin program refused (rc=$RC): $OUT"

# 2f. A program built against a newer glibc than this system's (prebuilt
#     for a newer Arch: megasync-bin, masterpdfeditor): refused. (The
#     version string stands in for the symbol versions such a build has.)
P="$T/pkg-newglibc"; mkdir -p "$P/usr/bin"
printf '#include <stdio.h>\nint main(void) { puts("GLIBC_2.99"); return 0; }\n' > "$T/newglibc.c"
gcc -o "$P/usr/bin/newglibc" "$T/newglibc.c" || exit 1
check "$P"
[ "$RC" -eq 1 ] && printf '%s\n' "$OUT" | grep -q '^glibc: needs 2.99' \
    && ok "a program needing a newer glibc is refused" || bad "newer glibc (rc=$RC): $OUT"

# 2g. The program is fine, but a library of the package that it loads
#     needs the newer glibc (megasync-bin's bundled FFmpeg): refused.
P="$T/pkg-newlib"; mkdir -p "$P/opt/fineapp/bin" "$P/opt/fineapp/lib"
printf 'const char *zt_new = "GLIBC_2.99";\nint zt_answer(void) { return 42; }\n' > "$T/newlib.c"
gcc -shared -fPIC -Wl,-soname,libzyvontest.so.9 -o "$P/opt/fineapp/lib/libzyvontest.so.9.0" "$T/newlib.c" || exit 1
ln -s libzyvontest.so.9.0 "$P/opt/fineapp/lib/libzyvontest.so.9"
gcc -o "$P/opt/fineapp/bin/fineapp" "$T/prog.c" -L"$T/lib" -lzyvontest -Wl,-rpath,'$ORIGIN/../lib' || exit 1
check "$P"
[ "$RC" -eq 1 ] && printf '%s\n' "$OUT" | grep -q '^glibc: needs 2.99' \
    && ok "a bundled library a program loads, needing a newer glibc, is refused" \
    || bad "bundled newer-glibc library (rc=$RC): $OUT"

# 2h. A bundled plugin that no program loads may need it: allowed.
P="$T/pkg-newplugin"; mkdir -p "$P/usr/bin" "$P/usr/lib/newplugin"
gcc -o "$P/usr/bin/plain" "$T/plain.c" || exit 1
gcc -shared -fPIC -o "$P/usr/lib/newplugin/plugin.so" "$T/newlib.c" || exit 1
check "$P"
[ "$RC" -eq 0 ] && ok "a plugin needing a newer glibc that no program loads is allowed" \
    || bad "unloaded newer-glibc plugin (rc=$RC): $OUT"

# 3. The library is bundled in the package (an /opt app): nothing missing.
P="$T/pkg-bundled"; mkdir -p "$P/opt/thing/lib"
cp "$T/lib/libzyvontest.so.9" "$P/opt/thing/lib/"
gcc -o "$P/opt/thing/thing" "$T/prog.c" -L"$T/lib" -lzyvontest -Wl,-rpath,'$ORIGIN/lib' || exit 1
check "$P"
[ "$RC" -eq 0 ] && ! printf '%s\n' "$OUT" | grep -q '^missing:' \
    && ok "a bundled library counts as present" || bad "bundled library (rc=$RC): $OUT"
printf '%s\n' "$OUT" | grep -q '^depends: .*libc6' \
    && ok "bundled-library package gets libc6" || bad "bundled libc6: $OUT"

# 4. A plain program: libc6, nothing missing.
P="$T/pkg-plain"; mkdir -p "$P/usr/bin"
gcc -o "$P/usr/bin/plain" "$T/plain.c" || exit 1
check "$P"
[ "$RC" -eq 0 ] && printf '%s\n' "$OUT" | grep -q '^depends: libc6' \
    && ok "a plain program depends on libc6" || bad "plain program (rc=$RC): $OUT"

# 5. A library whose symbols file carries "(= ${binary:Version})"
#    (libkrb5support0): the dependency stays, the literal goes, because
#    dpkg-deb refuses it ("epoch in version is empty"; JetBrains IDEs).
K=/usr/lib/x86_64-linux-gnu/libkrb5support.so.0
if [ -e "$K" ] && grep -qs 'binary:Version' /var/lib/dpkg/info/libkrb5support0*.symbols; then
    P="$T/pkg-krb"; mkdir -p "$P/usr/bin"
    gcc -o "$P/usr/bin/krb" "$T/plain.c" -Wl,--no-as-needed "$K" || exit 1
    check "$P"
    if [ "$RC" -eq 0 ] && printf '%s\n' "$OUT" | grep -q '^depends: .*libkrb5support0' \
            && ! printf '%s\n' "$OUT" | grep -q 'binary:Version'; then
        ok "an unsubstituted \${binary:Version} is dropped"
    else
        bad "unsubstituted version (rc=$RC): $OUT"
    fi
else
    echo "skip libkrb5support0 case (not installed)"
fi

# 6. A library named as a dependency ("libgif.so", as Arch packages list
#    them) maps to the Debian package that ships it, from Debian's file
#    index, so the AUR's from-source copy (giflib-git) is not built.
eval "$(sed -n '/^soname_dep_packages()/,/^}/p' "$W")"
contents_fetch() { :; }
# shellcheck disable=SC2034  # read by the function above
ZYVON_OFFLINE=0; CONTENTS="$T/Contents-amd64.gz"
printf '%s\n' \
    'usr/lib/x86_64-linux-gnu/libgif.so          libdevel/libgif-dev' \
    'usr/lib/x86_64-linux-gnu/libgif.so.7        libs/libgif7' \
    'usr/lib/x86_64-linux-gnu/libgif.so.7.2.0    libs/libgif7' \
    'usr/lib/x86_64-linux-gnu/gimp/libgif.so.9   graphics/gimp' \
    'usr/share/doc/libgif.so.1                   doc/decoy' | gzip > "$CONTENTS"
r=$(soname_dep_packages libgif.so runtime | tr '\n' ' ')
[ "$r" = "libgif7 " ] && ok "libgif.so → libgif7" || bad "libgif.so runtime: '$r'"
r=$(soname_dep_packages libgif.so build | tr '\n' ' ')
[ "$r" = "libgif7 libgif-dev " ] && ok "libgif.so for a build → libgif7 + libgif-dev" || bad "libgif.so build: '$r'"
r=$(soname_dep_packages libgif.so.7 runtime | tr '\n' ' ')
[ "$r" = "libgif7 " ] && ok "libgif.so.7 → libgif7" || bad "libgif.so.7: '$r'"
r=$(soname_dep_packages libnothere.so build)
[ -z "$r" ] && ok "an unknown library maps to nothing" || bad "unknown library: '$r'"

# 7. What the package's own code imports and Arch ships inside a library:
#    GObject typelibs (gir1.2-*, bottles) and PySide modules (protonup-qt).
eval "$(sed -n '/^code_deps_packages()/,/^}/p' "$W")"
# A stand-in apt-cache: Debian has these (gir1.2-gst-1.0 is a Provides of
# gir1.2-gstreamer-1.0).
mkdir -p "$T/fakebin"
cat > "$T/fakebin/apt-cache" <<'EOS'
#!/bin/sh
case "$3" in
    gir1.2-secret-1|gir1.2-gtk-3.0|gir1.2-gst-1.0|gir1.2-gstreamer-1.0|gir1.2-adw-1) exit 0 ;;
    python3-pyside6.qtcore|python3-pyside6.qtgui|python3-pyside6.qtwidgets|python3-pyside6.qtsvg) exit 0 ;;
esac
exit 100
EOS
chmod +x "$T/fakebin/apt-cache"
OLDPATH="$PATH"; PATH="$T/fakebin:$PATH"
P="$T/pkg-code"; mkdir -p "$P/usr/bin" "$P/usr/share/app" "$P/DEBIAN"
printf "import gi\ngi.require_version('Secret', '1')\ngi.require_version(\"Gtk\", \"3.0\")\ngi.require_version('Gst', '1.0')\ngi.require_version('Nothere', '9')\n" > "$P/usr/share/app/a.py"
printf '#!/usr/bin/python3\nfrom PySide6.QtCore import Qt\nfrom PySide6 import QtGui, QtWidgets  # ui\nimport PySide6.QtSvg as s\n' > "$P/usr/bin/app"
printf "import Adw from 'gi://Adw?version=1';\n" > "$P/usr/share/app/m.js"
printf '%s\n' 'usr/lib/x86_64-linux-gnu/girepository-1.0/Gst-1.0.typelib introspection/gir1.2-gstreamer-1.0' | gzip > "$CONTENTS"
r=$(code_deps_packages "$P" | tr '\n' ' ')
[ "$r" = "gir1.2-adw-1 gir1.2-gstreamer-1.0 gir1.2-gtk-3.0 gir1.2-secret-1 python3-pyside6.qtcore python3-pyside6.qtgui python3-pyside6.qtsvg python3-pyside6.qtwidgets " ] \
    && ok "typelibs and PySide modules the code imports become dependencies" || bad "code deps: '$r'"
P="$T/pkg-nocode"; mkdir -p "$P/usr/bin"; printf '#!/bin/sh\necho hi\n' > "$P/usr/bin/hi"
r=$(code_deps_packages "$P")
[ -z "$r" ] && ok "code without such imports adds nothing" || bad "no-code deps: '$r'"
PATH="$OLDPATH"

# 8. An official Arch Python package found by the module it installs, not
#    by its name (python-pyserial is python3-serial; python-wxpython is
#    found through Debian's file index as python3-wxgtk4.0). Before, both
#    fell through to AUR -git providers and wxWidgets was built from git.
eval "$(sed -n '/^python_module_package()/,/^}/p;/^arch_files_evidence()/,/^}/p' "$W")"
apt_has() { case "$1" in python3-serial|python3-lark) return 0 ;; esac; return 1; }
r=$(printf '%s\n' usr/ usr/bin/pyserial-miniterm usr/lib/python3.14/site-packages/serial/ \
    usr/lib/python3.14/site-packages/serial/__init__.py usr/lib/python3.14/site-packages/serial/tools/__init__.py \
    | python_module_package)
[ "$r" = python3-serial ] && ok "python-pyserial → python3-serial (its module)" || bad "pyserial module: '$r'"
WX='usr/lib/python3.14/site-packages/wx/__init__.py'
r=$(printf '%s\n' "$WX" | python_module_package)
[ -z "$r" ] && ok "a module Debian names otherwise maps to nothing here" || bad "wx module: '$r'"
r=$(printf '%s\n' "$WX" usr/lib/libwx_gtk3u_core-3.2.so.0 | arch_files_evidence | tr '\n' ' ')
[ "$r" = "R usr/lib/python3/dist-packages/wx/__init__.py L usr/lib/x86_64-linux-gnu/libwx_gtk3u_core-3.2.so.0 L usr/lib/libwx_gtk3u_core-3.2.so.0 " ] \
    && ok "site-packages files are looked up as dist-packages in Debian's file index" || bad "evidence: '$r'"

# 9. libblas.so.3 and liblapack.so.3 live in blas/ and lapack/ below the
#    library directory in Debian (proton-ge-custom-bin was refused as
#    needing libraries "Debian does not have"); the other BLAS builds do not
#    count, and the plain directory still wins its own name.
eval "$(sed -n '/^soname_packages()/,/^}/p' "$W")"
ZYVON_OFFLINE=0; contents_fetch() { :; }
printf '%s\n' \
    'usr/lib/x86_64-linux-gnu/blas/libblas.so.3            libs/libblas3' \
    'usr/lib/x86_64-linux-gnu/lapack/liblapack.so.3        libs/liblapack3' \
    'usr/lib/x86_64-linux-gnu/openblas-serial/libblas.so.3 libs/libopenblas0-serial' \
    'usr/lib/x86_64-linux-gnu/libgif.so.7                  libs/libgif7' | gzip > "$CONTENTS"
r=$(soname_packages libblas.so.3 liblapack.so.3 libgif.so.7 libnothere.so.1 | tr '\n' ' ')
[ "$r" = "libblas.so.3 libblas3 liblapack.so.3 liblapack3 libgif.so.7 libgif7 " ] \
    && ok "libblas.so.3 / liblapack.so.3 → libblas3 / liblapack3" || bad "blas/lapack: '$r'"

# A library only 32-bit files need (proton-ge-custom-bin's ld-linux.so.2)
#    never refuses the package, also with a launcher script in /usr/bin.
eval "$(sed -n '/^main_program()/,/^}/p; /^missing_lib_packages()/,/^}/p; /^join_list()/,/^}/p' "$W")"
warn() { echo "$*" >&2; }
P="$T/pkg-32"; mkdir -p "$P/usr/bin" "$P/usr/share/tool/files"
printf '#!/bin/sh\nexec /usr/share/tool/files/run "$@"\n' > "$P/usr/bin/tool"
echo "ld-linux.so.2 elf32-i386 $P/usr/share/tool/files/wine" > "$T/miss32"
if missing_lib_packages "$T/miss32" tool-bin "$P" > /dev/null 2> "$T/err32"; then
    ok "a library only 32-bit files need does not refuse the package"
else bad "32-bit only: $(cat "$T/err32")"; fi
echo "libnothere.so.1 elf64-x86-64 $P/usr/share/tool/files/run" >> "$T/miss32"
missing_lib_packages "$T/miss32" tool-bin "$P" > /dev/null 2>&1 \
    && bad "a missing 64-bit library of the launcher's program was let through" \
    || ok "a missing 64-bit library of the launcher's program still does"

# write_maint_scripts must not change its caller's _pkg (install_pkgs then
#    tried "asar-bin" after notion-app-electron had failed).
eval "$(sed -n '/^write_maint_scripts()/,/^}/p' "$W")"
mkdir -p "$T/ms/DEBIAN"; _pkg=notion-app-electron
write_maint_scripts "$T/ms" asar 1.0-1 "" >/dev/null 2>&1
[ "$_pkg" = notion-app-electron ] && ok "converting a dependency keeps the name of the app" || bad "_pkg became $_pkg"

[ "$fails" -eq 0 ] && echo "all library checks passed" || echo "$fails library check(s) failed"
[ "$fails" -eq 0 ]
