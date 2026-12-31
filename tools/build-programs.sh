#!/bin/sh
# build-programs.sh: build the Rust programs of zyvon OS (pkx, zyvon-install,
# zyvon-qr) the way the images take them.
#
#   tools/build-programs.sh [DIR]     DIR: put a copy of them there as well
#
# Rust writes the paths of its sources into a program, for its error messages:
# with plain `cargo build` these are the folders and the account of whoever
# built it. Here the home directory becomes "/build".
set -eu
cd "$(dirname "$0")/.."
for p in pkx:pkx zyvon-installer:zyvon-install zyvon-qr:zyvon-qr; do
    dir=${p%%:*} name=${p#*:}
    (cd "$dir" && cargo build --release --locked \
        --config "target.'cfg(unix)'.rustflags=[\"--remap-path-prefix=$HOME=/build\"]")
    out=$dir/target/release/$name
    [ "$name" = zyvon-qr ] && out=$dir/target/x86_64-unknown-linux-gnu/release/$name
    if grep -aqF "$HOME" "$out"; then
        echo "ERROR: $out still names $HOME" >&2
        exit 1
    fi
    [ -z "${1:-}" ] || install -D -m 755 "$out" "$1/$name"
done
