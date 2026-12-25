use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let vendor = manifest.join("vendor");
    let dav1d = vendor.join("dav1d");
    let libavif = vendor.join("libavif");
    let dav1d_build = out.join("dav1d-build");
    let dav1d_install = out.join("dav1d-install");
    let avif_build = out.join("libavif-build");
    let rav1e_stub = out.join("librav1e.a");

    for path in [
        "vendor/libavif/include/avif/avif.h",
        "vendor/libavif/src/avif.c",
        "vendor/dav1d/meson.build",
        "vendor/dav1d/src/meson.build",
        "vendor/rav1e/rav1e.h",
        "src/shim.c",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-env-changed=ANDROID_NDK_HOME");
    println!("cargo:rerun-if-env-changed=ANDROID_NDK_ROOT");

    // Neither tool takes other settings for a folder it knows.
    for old in [&dav1d_build, &avif_build] {
        std::fs::remove_dir_all(old).ok();
    }

    let mut meson = Command::new(env::var_os("PROMTUZ_MESON").unwrap_or_else(|| "meson".into()));
    meson
        .arg("setup")
        .arg("--buildtype=release")
        .arg("--default-library=static")
        .arg("--prefix")
        .arg(&dav1d_install)
        .arg("--libdir=lib")
        .arg("-Denable_tools=false")
        .arg("-Denable_examples=false")
        .arg("-Denable_tests=false")
        .arg(format!("-Denable_asm={}", dav1d_asm_enabled(&target)))
        .arg(&dav1d_build)
        .arg(&dav1d);
    if target.contains("android") {
        meson.arg("--cross-file").arg(android_cross_file(&out, &target));
    } else if let Some(sdk) = ios_sdk(&target) {
        meson.arg("--cross-file").arg(ios_cross_file(&out, &target, sdk));
    } else if is_elsewhere(&target) {
        meson.arg("--cross-file").arg(desktop_cross_file(&out, &target));
    }
    if target.contains("windows") {
        meson.arg(format!("-Db_vscrt={}", if is_crt_static() { "mt" } else { "md" }));
    }
    run(&mut meson, "Meson is required to build the vendored dav1d decoder");
    run(Command::new("ninja").arg("-C").arg(&dav1d_build), "Ninja is required to build dav1d");
    run(
        Command::new("ninja").arg("-C").arg(&dav1d_build).arg("install"),
        "Ninja could not install dav1d",
    );
    // An archive with no members; Apple's `ar` refuses to make one.
    std::fs::write(&rav1e_stub, "!<arch>\n").expect("write the rav1e ABI placeholder");

    let mut cmake = Command::new("cmake");
    cmake
        .arg("-S")
        .arg(&libavif)
        .arg("-B")
        .arg(&avif_build)
        .arg("-DBUILD_SHARED_LIBS=OFF")
        .arg("-DAVIF_BUILD_APPS=OFF")
        .arg("-DAVIF_BUILD_EXAMPLES=OFF")
        .arg("-DAVIF_BUILD_TESTS=OFF")
        .arg("-DAVIF_CODEC_AOM=OFF")
        .arg("-DAVIF_CODEC_DAV1D=SYSTEM")
        .arg("-DAVIF_CODEC_RAV1E=SYSTEM")
        .arg("-DCMAKE_DISABLE_FIND_PACKAGE_PkgConfig=TRUE")
        .arg("-DAVIF_LIBYUV=OFF")
        .arg("-DAVIF_ZLIBPNG=OFF")
        .arg(format!("-DCMAKE_PREFIX_PATH={}", dav1d_install.display()))
        .arg(format!("-DDAV1D_INCLUDE_DIR={}", dav1d_install.join("include").display()))
        .arg(format!("-DDAV1D_LIBRARY={}", dav1d_install.join("lib/libdav1d.a").display()))
        .arg(format!("-DDAV1D_LIBRARIES={}", dav1d_install.join("lib/libdav1d.a").display()))
        .arg(format!("-DRAV1E_INCLUDE_DIR={}", vendor.join("rav1e").display()))
        .arg(format!("-DRAV1E_LIBRARY={}", rav1e_stub.display()))
        .arg(format!("-DRAV1E_LIBRARIES={}", rav1e_stub.display()));
    configure_android(&mut cmake, &target);
    if let Some(sdk) = ios_sdk(&target) {
        cmake
            .arg("-DCMAKE_SYSTEM_NAME=iOS")
            .arg(format!("-DCMAKE_OSX_SYSROOT={sdk}"))
            .arg("-DCMAKE_OSX_ARCHITECTURES=arm64")
            .arg(format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={IOS_MIN}"))
            .arg("-DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY");
    }
    if !target.contains("android") {
        // The NDK has a default for this.
        cmake.arg("-DCMAKE_BUILD_TYPE=Release");
    }
    if target.contains("windows") {
        let dll = if is_crt_static() { "" } else { "DLL" };
        cmake.arg("-GNinja").arg(format!("-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded{dll}"));
    }
    if is_elsewhere(&target) {
        // From cargo-zigbuild or cargo-xwin.
        let file = format!("CMAKE_TOOLCHAIN_FILE_{}", target.replace('-', "_"));
        let file = env::var(&file).unwrap_or_else(|_| panic!("{file} is needed to build for {target} here"));
        cmake.arg(format!("-DCMAKE_TOOLCHAIN_FILE={file}")).arg("-DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY");
    }
    run(&mut cmake, "CMake could not configure the vendored libavif decoder");
    run(Command::new("cmake").arg("--build").arg(&avif_build), "CMake could not build libavif");

    let include = libavif.join("include");
    cc::Build::new()
        .file("src/shim.c")
        .include(&include)
        .warnings(true)
        .compile("promtuz_avif_shim");
    println!("cargo:rustc-link-search=native={}", avif_build.display());
    println!("cargo:rustc-link-lib=static=avif_internal");
    println!("cargo:rustc-link-search=native={}", dav1d_install.join("lib").display());
    println!("cargo:rustc-link-lib=static=dav1d");
}

fn dav1d_asm_enabled(target: &str) -> bool {
    let has_nasm = !target.starts_with("x86_64-") || Command::new("nasm").arg("-v").output().is_ok();
    if !has_nasm {
        println!("cargo:warning=nasm isn't installed, so photos are decoded several times slower");
    }
    has_nasm
}

/// Linux or Windows, from another system or processor.
fn is_elsewhere(target: &str) -> bool {
    let host = env::var("HOST").unwrap();
    let same = |system: &str| host.contains(system) && host.split('-').next() == target.split('-').next();
    ["linux-gnu", "windows"].iter().any(|system| target.contains(system) && !same(system))
}

fn is_crt_static() -> bool {
    env::var("CARGO_CFG_TARGET_FEATURE").is_ok_and(|features| features.split(',').any(|it| it == "crt-static"))
}

/// The compiler cargo uses for the target too.
fn desktop_cross_file(out: &Path, target: &str) -> PathBuf {
    let build = cc::Build::new();
    let compiler = build.get_compiler();
    let words = std::iter::once(compiler.path().display().to_string())
        .chain(compiler.args().iter().map(|arg| arg.to_string_lossy().into_owned()));
    let words: Vec<_> = words.map(|word| format!("'{word}'")).collect();
    let system = if target.contains("windows") { "windows" } else { "linux" };
    let cpu = target.split('-').next().unwrap();
    let cross = out.join(format!("dav1d-{target}.meson"));
    std::fs::write(
        &cross,
        format!(
            "[binaries]\nc = [{}]\nar = '{}'\n\n[properties]\nneeds_exe_wrapper = true\n\n[host_machine]\nsystem = '{system}'\ncpu_family = '{cpu}'\ncpu = '{cpu}'\nendian = 'little'\n",
            words.join(", "),
            build.get_archiver().get_program().to_string_lossy(),
        ),
    )
    .expect("could not write dav1d cross file");
    cross
}

fn run(command: &mut Command, missing_tool: &str) {
    let display = format!("{command:?}");
    match command.status() {
        Ok(status) if status.success() => {},
        Ok(status) => panic!("{missing_tool}: {display} exited {status}"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            panic!("{missing_tool}. Install it locally; native sources are already vendored.")
        },
        Err(error) => panic!("{missing_tool}: {display}: {error}"),
    }
}

fn android_cross_file(out: &Path, target: &str) -> PathBuf {
    let (triple, family, cpu) = match target {
        t if t.starts_with("aarch64-") => ("aarch64-linux-android", "aarch64", "aarch64"),
        t if t.starts_with("armv7-") => ("armv7a-linux-androideabi", "arm", "arm"),
        t if t.starts_with("x86_64-") => ("x86_64-linux-android", "x86_64", "x86_64"),
        t if t.starts_with("i686-") => ("i686-linux-android", "x86", "x86"),
        _ => panic!("unsupported Android target: {target}"),
    };
    let ndk = env::var("ANDROID_NDK_HOME")
        .or_else(|_| env::var("ANDROID_NDK_ROOT"))
        .expect("ANDROID_NDK_HOME is required for Android builds");
    let prebuilt = std::fs::read_dir(Path::new(&ndk).join("toolchains/llvm/prebuilt"))
        .expect("Android NDK LLVM toolchain is missing")
        .find_map(Result::ok)
        .map(|entry| entry.path())
        .expect("Android NDK has no LLVM host toolchain");
    let bin = prebuilt.join("bin");
    let cross = out.join(format!("dav1d-{target}.meson"));
    std::fs::write(
        &cross,
        format!(
            "[binaries]\nc = '{compiler}'\ncpp = '{compiler}++'\nar = '{ar}'\nstrip = '{strip}'\npkg-config = 'pkg-config'\n\n[properties]\nneeds_exe_wrapper = true\n\n[host_machine]\nsystem = 'android'\ncpu_family = '{family}'\ncpu = '{cpu}'\nendian = 'little'\n",
            compiler = bin.join(format!("{triple}26-clang")).display(),
            ar = bin.join("llvm-ar").display(),
            strip = bin.join("llvm-strip").display(),
            family = family,
            cpu = cpu,
        ),
    )
    .expect("could not write dav1d Android cross file");
    cross
}

const IOS_MIN: &str = "17.0";

fn ios_sdk(target: &str) -> Option<&'static str> {
    match target {
        "aarch64-apple-ios-sim" => Some("iphonesimulator"),
        "aarch64-apple-ios" => Some("iphoneos"),
        _ => None,
    }
}

fn ios_cross_file(out: &Path, target: &str, sdk: &str) -> PathBuf {
    let (triple, subsystem) = if sdk == "iphonesimulator" {
        (format!("arm64-apple-ios{IOS_MIN}-simulator"), "ios-simulator")
    } else {
        (format!("arm64-apple-ios{IOS_MIN}"), "ios")
    };
    let tool = |name: &str| format!("['xcrun', '--sdk', '{sdk}', '{name}']");
    let compiler = |name: &str| format!("['xcrun', '--sdk', '{sdk}', '{name}', '-target', '{triple}']");
    let cross = out.join(format!("dav1d-{target}.meson"));
    std::fs::write(
        &cross,
        format!(
            "[binaries]\nc = {}\ncpp = {}\nar = {}\nstrip = {}\n\n[properties]\nneeds_exe_wrapper = true\n\n[host_machine]\nsystem = 'darwin'\nsubsystem = '{subsystem}'\ncpu_family = 'aarch64'\ncpu = 'aarch64'\nendian = 'little'\n",
            compiler("clang"),
            compiler("clang++"),
            tool("ar"),
            tool("strip"),
        ),
    )
    .expect("could not write dav1d iOS cross file");
    cross
}

fn configure_android(cmake: &mut Command, target: &str) {
    if !target.contains("android") {
        return;
    }
    let ndk = env::var("ANDROID_NDK_HOME")
        .or_else(|_| env::var("ANDROID_NDK_ROOT"))
        .expect("ANDROID_NDK_HOME is required for Android builds");
    let abi = match target {
        t if t.starts_with("aarch64-") => "arm64-v8a",
        t if t.starts_with("armv7-") => "armeabi-v7a",
        t if t.starts_with("x86_64-") => "x86_64",
        t if t.starts_with("i686-") => "x86",
        _ => panic!("unsupported Android target: {target}"),
    };
    cmake
        .arg("-DCMAKE_SYSTEM_NAME=Android")
        .arg(format!("-DCMAKE_ANDROID_NDK={ndk}"))
        .arg(format!("-DCMAKE_ANDROID_ARCH_ABI={abi}"))
        .arg("-DCMAKE_ANDROID_API=26");
}
