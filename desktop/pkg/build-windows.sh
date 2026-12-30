#!/bin/sh
# Builds target/Promtuz-Setup-<version>.exe and target/Promtuz-<version>-windows-x86_64.zip, on Windows from
# Git Bash or on a Mac with cargo-xwin. The gpui 0.3.0 shaders are checked in under
# desktop/pkg/windows/shaders; a Windows build compiles fresh ones into target/windows-shaders, and
# GPUI_SHADERS_DIR can name another folder.
set -e
cd "$(dirname "$0")/../.."

command -v makensis >/dev/null || { echo "makensis (NSIS) builds the installer" >&2; exit 1; }

target=x86_64-pc-windows-msvc
# Runs without Visual C++'s redistributable.
export RUSTFLAGS="-C target-feature=+crt-static --remap-path-prefix=$HOME=home"
export AWS_LC_SYS_PREBUILT_NASM=1
out=target/$target/release
mkdir -p target/windows-package
python3 -X utf8 tools/licenses/desktop.py $target target/windows-package/licenses.txt

if [ "${OS:-}" = Windows_NT ]; then
    : "${OPENSSL_SRC_PERL:?names no perl for Windows, such as Strawberry Perl}"
    cl=$(command -v cl) || { echo "start Git Bash from Visual Studio's x64 Native Tools prompt" >&2; exit 1; }
    export RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$(cygpath -w "$HOME")=home"
    # Git's own link would come first.
    PATH=$(dirname "$cl"):$PATH
    rc -nologo -fo target/icon.res desktop/pkg/windows/promtuz.rc
    # Leaves the shaders of only this version.
    cargo clean --release --target $target -p gpui_renderer_d3d11
    cargo rustc --release -p desktop --bin promtuz --target $target -- -C link-arg=target/icon.res
    mkdir -p target/windows-shaders
    find $out/build -name '*.cso' -exec cp {} target/windows-shaders/ \;
else
    : "${GPUI_SHADERS_DIR:=$PWD/desktop/pkg/windows/shaders}"
    export GPUI_SHADERS_DIR
    llvm=${LLVM:-$(brew --prefix llvm)}/bin
    # OpenSSL's own build for this compiler needs Windows, the one for MinGW doesn't.
    source=$(cargo metadata --format-version 1 --filter-platform $target |
        python3 -c "import json,sys; print(next(p['manifest_path'] for p in json.load(sys.stdin)['packages'] if p['name']=='openssl-src')[:-10])")openssl
    ssl=$PWD/target/windows-$(basename "$(dirname "$source")")
    if [ ! -f "$ssl/lib/libssl.lib" ]; then
        cargo xwin env --target $target >/dev/null
        sdk=${XWIN_CACHE_DIR:-$HOME/Library/Caches/cargo-xwin}/xwin
        cc="$llvm/clang --target=$target -fms-runtime-lib=static -isystem $sdk/crt/include"
        for part in ucrt um shared; do cc="$cc -isystem $sdk/sdk/include/$part"; done
        rm -rf "$ssl"
        mkdir -p "$ssl/build"
        (
            cd "$ssl/build"
            CC="$cc" AR="$llvm/llvm-ar" RANLIB=true perl "$source/Configure" mingw64 --prefix="$ssl" --libdir=lib \
                no-shared no-tests no-apps no-docs no-engine no-module no-legacy no-comp no-dso
            make -s -j8 build_libs
            make -s install_dev
        ) >"$ssl/log.txt" 2>&1 || { tail -20 "$ssl/log.txt" >&2; exit 1; }
        mv "$ssl/lib/libcrypto.a" "$ssl/lib/libcrypto.lib"
        mv "$ssl/lib/libssl.a" "$ssl/lib/libssl.lib"
        rm -rf "$ssl/build"
    fi
    "$llvm/llvm-rc" -fo target/icon.res desktop/pkg/windows/promtuz.rc
    # clang-cl takes /Users/... for its option /U. This is another name of the same folder.
    export CARGO_TARGET_DIR=/System/Volumes/Data$PWD/target
    OPENSSL_DIR=$ssl OPENSSL_NO_VENDOR=1 OPENSSL_STATIC=1 \
        cargo xwin rustc --release -p desktop --bin promtuz --target $target -- -C link-arg=$PWD/target/icon.res
fi

version=$(cargo pkgid -p desktop | sed 's/.*[#@]//')
if [ "${OS:-}" = Windows_NT ]; then
    abspath() { cygpath -w "$PWD/$1"; }
else
    abspath() { printf '%s\n' "$PWD/$1"; }
fi
rm -f "target/Promtuz-Setup-$version.exe"
# makensis crashes on a Mac without a UTF-8 locale.
LC_ALL=en_US.UTF-8 makensis -DVERSION="$version" -DEXE="$(abspath "$out/promtuz.exe")" \
    -DLICENSES="$(abspath target/windows-package/licenses.txt)" \
    -DICON="$(abspath desktop/pkg/windows/icon.ico)" \
    -DOUTFILE="$(abspath "target/Promtuz-Setup-$version.exe")" \
    desktop/pkg/windows/promtuz.nsi >/dev/null

archive=target/Promtuz-$version-windows-x86_64.zip
rm -f "$archive"
if command -v zip >/dev/null; then
    zip -qj "$archive" $out/promtuz.exe target/windows-package/licenses.txt
else
    powershell -Command "Compress-Archive $out/promtuz.exe,target/windows-package/licenses.txt $archive"
fi
echo "target/Promtuz-Setup-$version.exe"
echo "$archive"
