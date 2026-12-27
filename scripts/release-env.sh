# Sourced by both platform builders. Cargo accepts a unit separator between flags.
flags=${CARGO_ENCODED_RUSTFLAGS:-}
if [[ -z "$flags" && -n "${RUSTFLAGS:-}" ]]; then
    flags="${RUSTFLAGS// /$'\x1f'}"
fi
for prefix in "$HOME" "${CARGO_HOME:-$HOME/.cargo}" "$ROOT"; do
    flags="${flags:+$flags$'\x1f'}--remap-path-prefix=$prefix=/build"
done
export CARGO_ENCODED_RUSTFLAGS="$flags"
# clang-cl needs /clang: for flags forwarded to its clang driver.
if [[ "${BASH_SOURCE[1]}" == *package-windows.sh ]]; then
    export CFLAGS="${CFLAGS:-} /clang:-ffile-prefix-map=$HOME=/build /clang:-ffile-prefix-map=$ROOT=/build"
    export CXXFLAGS="${CXXFLAGS:-} /clang:-ffile-prefix-map=$HOME=/build /clang:-ffile-prefix-map=$ROOT=/build"
else
    export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=/build -ffile-prefix-map=$ROOT=/build"
    export CXXFLAGS="${CXXFLAGS:-} -ffile-prefix-map=$HOME=/build -ffile-prefix-map=$ROOT=/build"
fi
