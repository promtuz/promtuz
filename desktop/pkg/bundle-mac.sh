#!/bin/sh
# Builds target/Promtuz.app. Pass --release for an optimized one. Signs ad hoc unless SIGN_IDENTITY names
# a certificate; only a certificate lets Keychain recognize the app after a rebuild.
set -e
cd "$(dirname "$0")/.."

case "${1:-}" in
    --release) profile=release ;;
    "") profile=debug ;;
    *) echo "usage: bundle-mac.sh [--release]" >&2; exit 1 ;;
esac

export CARGO_TARGET_DIR=../target
# SQLCipher would otherwise use the OpenSSL they name, which other Macs lack.
env -u OPENSSL_DIR -u OPENSSL_LIB_DIR -u OPENSSL_INCLUDE_DIR cargo build -p desktop $1

app=../target/Promtuz.app
version=$(cargo pkgid -p desktop | sed 's/.*[#@]//')
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

xcrun actool ../design/Promtuz.icon --compile "$work" --app-icon Promtuz --platform macosx \
    --minimum-deployment-target 12.0 --output-partial-info-plist "$work/icon.plist" >/dev/null

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$work/Assets.car" "$work/Promtuz.icns" "$app/Contents/Resources/"
sed "s/@VERSION@/$version/" pkg/macos/Info.plist > "$app/Contents/Info.plist"
cp "../target/$profile/promtuz" "$app/Contents/MacOS/"
codesign --force --options runtime --entitlements pkg/macos/entitlements.plist --sign "${SIGN_IDENTITY:--}" "$app"
echo "target/Promtuz.app"
