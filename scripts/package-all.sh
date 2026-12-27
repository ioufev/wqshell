#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bash scripts/package-macos.sh arm64
bash scripts/package-macos.sh x86_64
bash scripts/package-windows.sh
python3 scripts/release.py verify
(cd dist && shasum -a 256 -c SHA256SUMS)
