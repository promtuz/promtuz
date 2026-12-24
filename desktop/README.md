# Promtuz Desktop

One app for macOS, Windows and Linux, written in Rust on [GPUI](https://gpui.rs). It uses libcore directly, without the UniFFI bindings the phone apps need. For now it starts core and opens a window.

```
app/        The program: menus, windows and putting the features together
features/   One crate per feature with its screens, state and logic. None built yet
session/    Runs libcore, holds the key to its data, turns its events into state
platform/   What each system does its own way, such as sealing the key
ui/         Our component library. Depends on GPUI only
pkg/        Icon source, bundle metadata and packaging scripts
```

Dependencies point down that list, and one feature never uses another.

## Running

```sh
cargo run -p desktop           # plain binary
./desktop/pkg/bundle-mac.sh    # target/Promtuz.app at the repo root, with its icon and name
```

On macOS, GPUI's guide asks for Xcode. Windows needs the MSVC tools and SDK. Linux needs the development packages for Wayland, xkbcommon, XCB, Fontconfig and Vulkan. Off macOS the database encryption also builds OpenSSL, which needs Perl, and NASM on Windows. Only macOS has been built so far. See the [GPUI installation guide](https://gpui.rs/docs/installation/).

`gpui` and `gpui_platform` must be on the same version; change both together.
