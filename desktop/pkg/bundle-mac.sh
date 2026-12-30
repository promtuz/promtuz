#!/bin/sh
# --dmg builds a release image without replacing the local development app.
# Signs ad hoc unless SIGN_IDENTITY names a certificate.
set -e
cd "$(dirname "$0")/.."

mode=${1:-}
usage() {
    echo "usage: bundle-mac.sh [--release | --dmg]" >&2
    exit 1
}
[ "$#" -le 1 ] || usage
case "$mode" in
    --dmg)
        command -v uvx >/dev/null || { echo "Install uv to build the macOS disk image." >&2; exit 1; }
        profile=release
        # Keep the builder's home path out of Rust diagnostics in shared builds.
        home=$(printf '%s' "$HOME" | sed 's/[\\"]/\\&/g')
        set -- --release --config "build.rustflags=[\"--remap-path-prefix=$home=home\"]"
        ;;
    --release) profile=release ;;
    "") profile=debug; set -- ;;
    *) usage ;;
esac

export CARGO_TARGET_DIR=../target
mkdir -p ../target
[ "$profile" = debug ] || python3 ../tools/licenses/desktop.py "$(rustc -vV | sed -n 's/^host: //p')" ../target/licenses-mac.txt
# SQLCipher would otherwise use the OpenSSL they name, which other Macs lack.
env -u OPENSSL_DIR -u OPENSSL_LIB_DIR -u OPENSSL_INCLUDE_DIR cargo build -p desktop "$@"

version=$(cargo pkgid -p desktop | sed 's/.*[#@]//')
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

xcrun actool ../design/Promtuz.icon --compile "$work" --app-icon Promtuz --platform macosx \
    --minimum-deployment-target 12.0 --output-partial-info-plist "$work/icon.plist" >/dev/null

if [ "$mode" = --dmg ]; then
    app=$work/Promtuz.app
else
    app=../target/Promtuz.app
    rm -rf "$app"
fi
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$work/Assets.car" "$work/Promtuz.icns" "$app/Contents/Resources/"
sed "s/@VERSION@/$version/" pkg/macos/Info.plist > "$app/Contents/Info.plist"
cp "../target/$profile/promtuz" "$app/Contents/MacOS/"
[ "$profile" = debug ] || cp ../target/licenses-mac.txt "$app/Contents/Resources/licenses.txt"
codesign --force --options runtime --entitlements pkg/macos/entitlements.plist --sign "${SIGN_IDENTITY:--}" "$app"
if [ "$mode" != --dmg ]; then
    echo "target/Promtuz.app"
    exit 0
fi

codesign --verify --strict "$app"
arch=$(lipo -archs "$app/Contents/MacOS/promtuz")
image="Promtuz-$version-macOS-$arch.dmg"
xcrun swift pkg/macos/Installer.swift "$work"
uvx --python 3.13 dmgbuild@2.0.0 -s pkg/macos/dmg.py \
    -D "app=$app" -D "background=$work/installer.png" Promtuz "$work/$image"
hdiutil verify -quiet "$work/$image"
mv "$work/$image" "../target/$image"
echo "target/$image"
