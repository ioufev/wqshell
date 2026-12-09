#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

if [[ "$(uname -s)" != "Darwin" ]]; then
    printf 'error: this packaging script only supports macOS.\n' >&2
    exit 1
fi

if (( $# > 1 )); then
    printf 'Usage: %s [arm64|x86_64]\n' "${0##*/}" >&2
    exit 2
fi

ARCH="${1:-$(uname -m)}"
case "$ARCH" in
    arm64) TARGET="aarch64-apple-darwin" ;;
    x86_64) TARGET="x86_64-apple-darwin" ;;
    *)
        printf 'error: unsupported macOS architecture: %s (expected arm64 or x86_64).\n' "$ARCH" >&2
        exit 2
        ;;
esac

for command in cargo plutil codesign xcrun ditto; do
    if ! command -v "$command" >/dev/null 2>&1; then
        printf 'error: required command not found: %s\n' "$command" >&2
        exit 1
    fi
done

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
BUNDLE_ID="${RSSH_BUNDLE_ID:-local.rssh.desktop}"
DIST_DIR="$ROOT/dist"
PACKAGE="rssh-macos-$ARCH"
OUTPUT_DIR="$DIST_DIR/$PACKAGE"
PLIST="$ROOT/packaging/macos/Info.plist"
MIN_MACOS="$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$PLIST")"
TARGET_DIR="$ROOT/target"
mkdir -p "$DIST_DIR"
STAGING="$(mktemp -d "$DIST_DIR/.rssh-app.XXXXXX")"
APP="$STAGING/rssh.app"
trap 'rm -rf "$STAGING"' EXIT

MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS" cargo build \
    --manifest-path "$ROOT/Cargo.toml" --target-dir "$TARGET_DIR" \
    --target "$TARGET" --release --locked --bin rssh --bin rssh-ai

BINARY="$TARGET_DIR/$TARGET/release/rssh"
if [[ "$(xcrun lipo -archs "$BINARY")" != "$ARCH" ]]; then
    printf 'error: binary architecture does not match %s.\n' "$ARCH" >&2
    exit 1
fi
BINARY_MIN="$(xcrun vtool -show-build "$BINARY" | awk '$1 == "minos" { print $2 }')"
if [[ "$BINARY_MIN" != "$MIN_MACOS" ]]; then
    printf 'error: binary minimum macOS %s does not match plist minimum %s.\n' \
        "${BINARY_MIN:-unknown}" "$MIN_MACOS" >&2
    exit 1
fi

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BINARY" "$APP/Contents/MacOS/rssh"
cp "${BINARY}-ai" "$APP/Contents/MacOS/rssh-ai"
cp "$ROOT/assets/icon.icns" "$APP/Contents/Resources/icon.icns"
cp "$ROOT/LICENSE" "$ROOT/ACKNOWLEDGMENTS.md" "$APP/Contents/Resources/"
cp "$ROOT/vendor/gpui-pre/LICENSE-APACHE" "$APP/Contents/Resources/GPUI-LICENSE-APACHE"
cp -R "$ROOT/assets/fonts/licenses" "$APP/Contents/Resources/font-licenses"
cp "$PLIST" "$APP/Contents/Info.plist"

/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $BUNDLE_ID" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $VERSION" "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"

codesign --force --sign - --identifier "$BUNDLE_ID" "$APP/Contents/MacOS/rssh"
codesign --force --sign - --identifier "$BUNDLE_ID.ai" "$APP/Contents/MacOS/rssh-ai"
codesign --force --sign - --identifier "$BUNDLE_ID" "$APP"
codesign --verify --deep --strict "$APP"

ditto -c -k --keepParent "$APP" "$STAGING/$PACKAGE.zip"

mkdir -p "$OUTPUT_DIR"
rm -rf "$OUTPUT_DIR/rssh.app"
mv "$APP" "$OUTPUT_DIR/rssh.app"
mv -f "$STAGING/$PACKAGE.zip" "$DIST_DIR/$PACKAGE.zip"

printf '\nCreated %s\nCreated %s\n' "$OUTPUT_DIR/rssh.app" "$DIST_DIR/$PACKAGE.zip"
printf 'Version: %s\nBundle ID: %s\nArchitecture: %s\nDeclared minimum macOS: %s\n' \
    "$VERSION" "$BUNDLE_ID" "$ARCH" "$MIN_MACOS"
printf 'Signing: ad-hoc (not notarized)\n'
du -sh "$OUTPUT_DIR/rssh.app" "$DIST_DIR/$PACKAGE.zip"
