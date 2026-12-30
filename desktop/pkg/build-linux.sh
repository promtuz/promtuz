#!/bin/sh
# Builds target/Promtuz-<version>-linux-x86_64.tar.gz with cargo-zigbuild, on Linux or a Mac. It runs with glibc
# 2.31, as in Ubuntu 20.04 and Debian 11, and later. Linux itself can build it without, for its own glibc.
set -e
cd "$(dirname "$0")/../.."

target=x86_64-unknown-linux-gnu
mkdir -p target
python3 tools/licenses/desktop.py $target target/licenses-linux.txt
# Found when it runs, so that building doesn't need it.
export RUST_FONTCONFIG_DLOPEN=1

# No home folder's name in the binary.
export RUSTFLAGS="--remap-path-prefix=$HOME=home"

if ! command -v cargo-zigbuild >/dev/null; then
    [ "$(uname -sm)" = "Linux x86_64" ] || { echo "needs cargo-zigbuild and zig" >&2; exit 1; }
    echo "It will need this computer's glibc. cargo-zigbuild makes one for older systems too." >&2
    cargo build --release -p desktop --target $target
else
    # Only the names of what these hold are needed to link with them.
    stubs=target/linux-stubs
    mkdir -p $stubs
    stub() {
        source=$(cargo metadata --format-version 1 --filter-platform $target |
            python3 -c "import json,sys; print(next(p['manifest_path'] for p in json.load(sys.stdin)['packages'] if p['name']=='$3')[:-10])")
        grep -rhoE "\bfn $4\w+" "$source$5" | sort -u | sed 's/^fn \(.*\)/void \1(void) {}/' > "$stubs/$1.c"
        zig cc -target x86_64-linux-gnu -shared -Wl,-soname,"lib$1.so.$2" -o "$stubs/lib$1.so" "$stubs/$1.c"
    }
    stub xkbcommon 0 xkbcommon xkb_ src/xkb/ffi.rs
    stub xkbcommon-x11 0 xkbcommon xkb_x11_ src/xkb/x11/ffi.rs
    stub xcb 1 x11rb xcb_ src/xcb_ffi
    RUSTFLAGS="$RUSTFLAGS -L native=$PWD/$stubs" cargo zigbuild --release -p desktop --target $target.2.31
fi

app=target/linux/promtuz
rm -rf "$app"
mkdir -p "$app/bin" "$app/share/applications" "$app/share/icons/hicolor/scalable/apps" \
    "$app/share/polkit-1/actions" "$app/share/doc/promtuz"
cp target/licenses-linux.txt "$app/share/doc/promtuz/licenses.txt"
cp target/$target/release/promtuz "$app/bin/"
cp desktop/pkg/linux/com.promtuz.Desktop.desktop "$app/share/applications/"
cp desktop/pkg/linux/com.promtuz.Desktop.policy "$app/share/polkit-1/actions/"
cp desktop/pkg/icon.svg "$app/share/icons/hicolor/scalable/apps/com.promtuz.Desktop.svg"
version=$(cargo pkgid -p desktop | sed 's/.*[#@]//')
archive=target/Promtuz-$version-linux-x86_64.tar.gz
# Whoever built it stays out of it.
python3 - "$archive" <<'END'
import sys
import tarfile
def plain(it):
    it.uid = it.gid = 0
    it.uname = it.gname = "root"
    return it
with tarfile.open(sys.argv[1], "w:gz") as tar:
    tar.add("target/linux/promtuz", "promtuz", filter=plain)
END
echo "$archive"
