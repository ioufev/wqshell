#!/usr/bin/env bash
# Build the same Cargo.lock-pinned OpenSSL with a neutral installation prefix.
# A regular vendored build embeds its actual OUT_DIR in OpenSSL version data.
set -euo pipefail
case "$1" in
    aarch64-apple-darwin) configure=darwin64-arm64-cc ;;
    x86_64-apple-darwin) configure=darwin64-x86_64-cc ;;
    *) exit 2 ;;
esac
source_dir=$(cargo metadata --format-version 1 --locked --filter-platform "$1" |
    python3 -c 'import json,sys,pathlib
[p] = [p for p in json.load(sys.stdin)["packages"] if p["name"]=="openssl-src"]
print(pathlib.Path(p["manifest_path"]).parent / "openssl")')
cache="$PWD/target/$1/tls/$(basename "$(dirname "$source_dir")")-$2-$(shasum -a 256 "$0" | cut -c1-12)"
if [[ ! -f "$cache/.complete" ]]; then
    mkdir -p "$(dirname "$cache")"
    staging=$(mktemp -d "$(dirname "$cache")/build.XXXXXX")
    (
        cd "$staging"
        unset CFLAGS CXXFLAGS CPPFLAGS LDFLAGS
        export MACOSX_DEPLOYMENT_TARGET="$2"
        cp -R "$source_dir/." .
        perl ./Configure "$configure" --prefix=/usr/local --openssldir=/etc/ssl \
            no-shared no-module no-tests no-comp no-zlib no-zlib-dynamic no-dso no-engine
        make -j"$(sysctl -n hw.ncpu)" build_libs
        test -s libcrypto.a && test -s libssl.a
        touch .complete
    ) >&2
    mv "$staging" "$cache"
fi
printf '%s\n' "$cache"
