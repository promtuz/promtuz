#!/bin/sh
# A development build is "Promtuz Dev" with an amber icon, next to the release app.
# Signs ad hoc unless SIGN_IDENTITY names a certificate.
set -e
cd "$(dirname "$0")/.."

mode=${1:-}
usage() {
    echo "usage: bundle-mac.sh [--release | --dmg | --update]" >&2
    exit 1
}
[ "$#" -le 1 ] || usage
case "$mode" in
    --dmg | --update)
        [ "$mode" = --update ] || command -v uvx >/dev/null || { echo "Install uv to build the macOS disk image." >&2; exit 1; }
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

cp -R ../design/Promtuz.icon "$work/"
if [ "$profile" = debug ]; then
    sed -i '' -e 's/0.19608,0.47843,1.00000,1.0/1.00000,0.42000,0.05000,1.0/' \
        -e 's/0.39608,0.99216,1.00000,/1.00000,0.85000,0.40000,/' \
        -e 's/0.61176,1.00000,1.00000,/1.00000,0.93000,0.61000,/' "$work/Promtuz.icon/icon.json"
fi
xcrun actool "$work/Promtuz.icon" --compile "$work" --app-icon Promtuz --platform macosx \
    --minimum-deployment-target 12.0 --output-partial-info-plist "$work/icon.plist" >/dev/null

name=Promtuz
[ "$profile" = release ] || name="Promtuz Dev"
if [ "$mode" = --dmg ] || [ "$mode" = --update ]; then
    app=$work/$name.app
else
    app=../target/$name.app
    rm -rf "$app"
fi
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$work/Assets.car" "$work/Promtuz.icns" "$app/Contents/Resources/"
sed "s/@VERSION@/$version/" pkg/macos/Info.plist > "$app/Contents/Info.plist"
if [ "$profile" = debug ]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleName $name" -c "Set :CFBundleDisplayName $name" \
        -c "Set :CFBundleURLTypes:0:CFBundleURLSchemes:0 promtuz-dev" \
        -c "Set :CFBundleIdentifier com.promtuz.Desktop.dev" "$app/Contents/Info.plist"
fi
cp "../target/$profile/promtuz" "$app/Contents/MacOS/"
cp whats-new.md "$app/Contents/Resources/"
[ "$profile" = debug ] || cp ../target/licenses-mac.txt "$app/Contents/Resources/licenses.txt"
codesign --force --options runtime --entitlements pkg/macos/entitlements.plist --sign "${SIGN_IDENTITY:--}" "$app"
if [ "$mode" != --dmg ] && [ "$mode" != --update ]; then
    echo "target/$name.app"
    exit 0
fi

codesign --verify --strict "$app"
arch=$(lipo -archs "$app/Contents/MacOS/promtuz")
if [ "$mode" = --update ]; then
    # What the app replaces itself with. Whoever built it stays out of it.
    archive="Promtuz-$version-macos-$(uname -m | sed s/arm64/aarch64/).tar.xz"
    COPYFILE_DISABLE=1 tar --no-xattrs --uid 0 --gid 0 --uname root --gname wheel --options xz:compression-level=9 \
        -cJf "../target/$archive" -C "$work" "$name.app"
    echo "target/$archive"
    exit 0
fi
image="Promtuz-$version-macOS-$arch.dmg"
xcrun swift pkg/macos/Installer.swift "$work"
uvx --python 3.13 dmgbuild@2.0.0 -s pkg/macos/dmg.py \
    -D "app=$app" -D "background=$work/installer.png" Promtuz "$work/$image"
hdiutil verify -quiet "$work/$image"
mv "$work/$image" "../target/$image"
echo "target/$image"
