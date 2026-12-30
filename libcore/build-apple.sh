#!/bin/sh
# libcore for the Apple app: static libraries per platform and the Swift bindings, laid out where
# ios/Promtuz.xcodeproj looks for them. Run on a Mac from anywhere in the repo, before the first Xcode build.
#   ./libcore/build-apple.sh            # simulator
#   ./libcore/build-apple.sh --device   # plus iOS devices
set -eu
cd "$(git rev-parse --show-toplevel)"

TARGETS="aarch64-apple-ios-sim"
[ "${1:-}" = "--device" ] && TARGETS="$TARGETS aarch64-apple-ios"

OUT=ios/Core
for t in $TARGETS; do
    cargo rustc -q -p core --lib --crate-type staticlib --target "$t"
    case $t in
        aarch64-apple-ios-sim) dir=ios-sim ;;
        aarch64-apple-ios) dir=ios ;;
    esac
    mkdir -p "$OUT/$dir"
    cp "target/$t/debug/libcore.a" "$OUT/$dir/"
done

# Bindings come from a host dylib, which carries the same uniffi metadata as every target.
cargo build -q -p core --lib --target aarch64-apple-darwin
GEN=target/bindings/swift
cargo run -q -p uniffi-bindgen -- generate --library target/aarch64-apple-darwin/debug/libcore.dylib \
    --language swift --out-dir "$GEN"
mkdir -p "$OUT/include" ios/Promtuz/Generated
# uniffi escapes Swift keywords like `open` in the C header too, which C can't parse.
: > "$OUT/include/module.modulemap"
for c in core media call; do
    sed 's/`\([a-z]*\)`/\1/g' "$GEN/${c}FFI.h" > "$OUT/include/${c}FFI.h"
    cat "$GEN/${c}FFI.modulemap" >> "$OUT/include/module.modulemap"
    cp "$GEN/$c.swift" ios/Promtuz/Generated/
done
# The bundled resolver seeds, as Android takes them from secrets.properties.
SEEDS=$(sed -n 's/^RESOLVER_SEEDS=//p' android/secrets.properties 2>/dev/null || true)
printf 'let resolverSeeds = "%s"\n' "$SEEDS" > ios/Promtuz/Generated/Secrets.swift
echo "libcore ready in $OUT"
