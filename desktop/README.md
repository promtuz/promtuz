# Promtuz Desktop

One app for macOS, Windows and Linux, written in Rust on [GPUI](https://gpui.rs). It uses libcore directly, without the UniFFI bindings the phone apps need.

```
app/        The program: menus, windows and putting the features together
features/   One crate per feature with its screens, state and logic
session/    Runs libcore, holds the key to its data, turns its events into state
platform/   What each system does its own way, such as sealing the key
ui/         Our component library. Depends on GPUI only
pkg/        Icon source, bundle metadata and packaging scripts
```

Dependencies point down that list, and one feature never uses another.

## Running

```sh
cargo run -p desktop           # plain binary
./desktop/pkg/bundle-mac.sh    # target/Promtuz Dev.app at the repo root, with an amber icon and its own account
./desktop/pkg/bundle-mac.sh --dmg  # target/Promtuz-<version>-macOS-<arch>.dmg
./desktop/pkg/build-linux.sh   # target/Promtuz-<version>-linux-x86_64.tar.gz
./desktop/pkg/build-windows.sh # target/Promtuz-Setup-<version>.exe and target/Promtuz-<version>-windows-x86_64.zip
```

On macOS, install [uv](https://docs.astral.sh/uv/) for the disk image builder. The first run of `uvx` can download Python and dmgbuild. The `--dmg` option packages a release build for the build machine’s architecture. It leaves the development build alone. Open the DMG and drag Promtuz into Applications. Eject the image before launching the installed copy.

`pkg/macos/Installer.swift` draws the pixel background at 1× and 2×. Keep its arrow and label positions aligned with the native Finder icons in `pkg/macos/dmg.py`.

The default signature is ad hoc for testing. Set `SIGN_IDENTITY` to select an installed signing identity. The script does not notarize the image. Gatekeeper may block a downloaded test build on another Mac.

The Linux and Windows builders also run on a Mac, with `zig` and `cargo-zigbuild` for Linux, and `llvm`, `cargo-xwin` and `makensis` for Windows. Windows' shaders only compile on Windows: a build there leaves them in `target/windows-shaders`. The gpui 0.3.0 shaders are checked in at `desktop/pkg/windows/shaders`, and `GPUI_SHADERS_DIR` can name another folder.

On macOS, GPUI's guide asks for Xcode. Windows needs the MSVC tools and SDK. Linux needs the development packages for Wayland, xkbcommon, XCB, Fontconfig and Vulkan. Off macOS the database encryption also builds OpenSSL, which needs Perl, and NASM on Windows. Only the Mac app has been run so far. See the [GPUI installation guide](https://gpui.rs/docs/installation/).

`gpui` and `gpui_platform` must be on the same version; change both together.
