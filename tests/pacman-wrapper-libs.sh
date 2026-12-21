#!/bin/sh
# Library checks of the pacman wrapper's .deb conversion, on fake packages:
#   tests/pacman-wrapper-libs.sh [path/to/pacman-wrapper]
# Needs gcc and dpkg-shlibdeps (dpkg-dev); runs as a normal user, offline.
#  * a program that needs a library no Debian package has is refused
#    (prebuilt for a newer Arch: paru-bin needs libalpm.so.16, libssl.so.4)
#  * a plugin library that needs one is only warned about
#  * a library bundled in the package counts as present
#  * one missing library does not cost the other files their dependencies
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

[ "$fails" -eq 0 ] && echo "all library checks passed" || echo "$fails library check(s) failed"
[ "$fails" -eq 0 ]
