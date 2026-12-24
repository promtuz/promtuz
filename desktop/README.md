# Promtuz Desktop

One app for macOS, Windows and Linux, written in Rust on [GPUI](https://gpui.rs). It will use libcore directly, without the UniFFI bindings the phone apps need. For now it only opens a window.

```
src/        The app: windows, screens and, later, the bridge to libcore
ui/         Our component library. Depends on GPUI only, never on libcore
pkg/        Icon source, bundle metadata and packaging scripts
```

## Running

```sh
cd desktop
cargo run                  # plain binary
./pkg/bundle-mac.sh        # target/Promtuz.app at the repo root, with its icon and name
```

Run Cargo from this folder: `rust-toolchain.toml` picks a newer Rust here than the rest of the repo uses, because GPUI tracks the latest stable.

On macOS, GPUI's guide asks for Xcode. Windows needs the MSVC tools and SDK. Linux needs the development packages for Wayland, xkbcommon, XCB, Fontconfig and Vulkan. Only macOS has been built so far. See the [GPUI installation guide](https://gpui.rs/docs/installation/).

`gpui` and `gpui_platform` must be on the same version; change both together.
