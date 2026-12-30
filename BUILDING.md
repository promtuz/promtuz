# Building Promtuz

Everything is one Cargo workspace, except the Android app, which Gradle builds around it.

Clients need two things of the network they join: its public CA certificate at `.tls/RootCA.pem`, and `RESOLVER_SEEDS`. Both are compiled in.

## Android

Gradle cross-compiles libcore and generates the Kotlin bindings. You'll need:

- Rust with `cargo-ndk` and the `aarch64-linux-android` / `x86_64-linux-android` targets.
- Android SDK and NDK versions declared in [app/build.gradle.kts](android/app/build.gradle.kts), plus the Gradle daemon's [JDK toolchain](android/gradle/gradle-daemon-jvm.properties).
- A C/C++ build toolchain, CMake, Meson and Ninja for the bundled codecs. NASM enables dav1d assembly on x86_64.
- Python 3.11+ for the bundled [open-source license notices](tools/licenses/README.md).

Set the SDK path in `android/local.properties` (`sdk.dir`) or `ANDROID_HOME`. Put the network's public CA certificate at `.tls/RootCA.pem`; it gets compiled into libcore.

You'll also need your Firebase `android/app/google-services.json`. Set `RESOLVER_SEEDS=<resolver-public-key-hex>::<host:port>` in the ignored `android/secrets.properties`, separating multiple seeds with `\n` in that value.

```sh
cargo install cargo-ndk
rustup target add aarch64-linux-android x86_64-linux-android
cd android
./gradlew :app:assembleDebug
```

APKs are split by ABI under `android/app/build/outputs/apk/`. For signing, release builds and publication, see [the release tools](tools/scripts/README.md).

## Desktop

`cargo run -p desktop` with `RESOLVER_SEEDS` set. What each system needs, and the packages for macOS, Linux and Windows, are in [the desktop README](desktop/README.md).

## Servers

The relay, resolver and gateway are Rust binaries (`cargo run -p relay`, `-p resolver`, `-p gateway`). They need node configuration and CA-issued certificates; `common` provides the `certgen` tool. See the [relay](relay/README.md) and [resolver](resolver/README.md) operator guides.

Debian packages use `tools/scripts/build-deb.sh <crate>`, which builds through cargo-zigbuild against an older glibc. Packaging, signing and announcements are documented in [the release tools](tools/scripts/README.md).
