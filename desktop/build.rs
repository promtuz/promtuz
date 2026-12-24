use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

/// The resolver seeds stay out of git, in the same file the Android build reads.
fn main() {
    const FILE: &str = "../android/secrets.properties";
    println!("cargo:rerun-if-changed={FILE}");
    println!("cargo:rerun-if-env-changed=RESOLVER_SEEDS");
    let seeds =
        env::var("RESOLVER_SEEDS").ok().filter(|seeds| !seeds.trim().is_empty()).or_else(|| {
            let file = fs::read_to_string(FILE).ok()?;
            file.lines().find_map(|line| line.strip_prefix("RESOLVER_SEEDS=")).map(str::to_owned)
        });
    let seeds = seeds.expect("set RESOLVER_SEEDS, or put it in android/secrets.properties");
    println!("cargo:rustc-env=RESOLVER_SEEDS={}", seeds.trim().replace('\n', "\\n"));

    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "macos" {
        swift_adapter();
    }
}

fn swift_adapter() {
    const SOURCE: &str = "src/platform/macos.swift";
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let out = env::var("OUT_DIR").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap().replace("aarch64", "arm64");
    let version = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap();
    run(Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc", "-O", "-parse-as-library", "-emit-library", "-static"])
        .args(["-module-name", "PromtuzMac", "-target", &format!("{arch}-apple-macos{version}")])
        .args([SOURCE, "-o", &format!("{out}/libpromtuz_mac.a")]));
    let sdk = run(Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"]));
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-search=native={}/usr/lib/swift", sdk.trim());
    let swiftc = run(Command::new("xcrun").args(["-f", "swiftc"]));
    let toolchain = Path::new(swiftc.trim()).parent().unwrap().parent().unwrap();
    println!("cargo:rustc-link-search=native={}/lib/swift/macosx", toolchain.display());
    println!("cargo:rustc-link-lib=static=promtuz_mac");
}

fn run(command: &mut Command) -> String {
    let output = command.output().expect("Xcode's command line tools are needed");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}
