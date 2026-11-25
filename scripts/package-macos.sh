#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

if [[ "$(uname -s)" != "Darwin" ]]; then
    printf 'error: this packaging script only supports macOS.\n' >&2
    exit 1
fi

for command in cargo plutil codesign; do
    if ! command -v "$command" >/dev/null 2>&1; then
        printf 'error: required command not found: %s\n' "$command" >&2
        exit 1
    fi
done

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
BUNDLE_ID="${RSSH_BUNDLE_ID:-local.rssh.desktop}"
DIST_DIR="$ROOT/dist"
mkdir -p "$DIST_DIR"
STAGING="$(mktemp -d "$DIST_DIR/.rssh-app.XXXXXX")"
APP="$STAGING/rssh.app"
trap 'rm -rf "$STAGING"' EXIT

cargo build --manifest-path "$ROOT/Cargo.toml" --release --locked --bin rssh

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT/target/release/rssh" "$APP/Contents/MacOS/rssh"
cp "$ROOT/assets/icon.icns" "$APP/Contents/Resources/icon.icns"
cp "$ROOT/packaging/macos/Info.plist" "$APP/Contents/Info.plist"

/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $BUNDLE_ID" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $VERSION" "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"

codesign --force --sign - --identifier "$BUNDLE_ID" "$APP/Contents/MacOS/rssh"
codesign --force --sign - --identifier "$BUNDLE_ID" "$APP"
codesign --verify --deep --strict "$APP"

rm -rf "$DIST_DIR/rssh.app"
mv "$APP" "$DIST_DIR/rssh.app"

printf '\nCreated %s\n' "$DIST_DIR/rssh.app"
printf 'Version: %s\nBundle ID: %s\n' "$VERSION" "$BUNDLE_ID"
printf 'Signing: ad-hoc (not notarized)\n'
du -sh "$DIST_DIR/rssh.app"
