#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
case "$*" in
    "") export WQSHELL_RELEASE=0 ;;
    --release) export WQSHELL_RELEASE=1 ;;
    *) echo "Usage: $0 [--release]" >&2; exit 2 ;;
esac
bash scripts/package-macos.sh arm64
bash scripts/package-macos.sh x86_64
bash scripts/package-windows.sh
if [[ "$WQSHELL_RELEASE" == 1 ]]; then
    python3 scripts/release.py sign
    (cd dist && shasum -a 256 -c SHA256SUMS)
else
    python3 scripts/dev-artifacts.py
    (cd dist/dev && shasum -a 256 -c SHA256SUMS)
fi
