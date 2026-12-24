use std::env;
use std::fs;

/// The resolver seeds stay out of git, in the same file the Android build reads.
fn main() {
    const FILE: &str = "../../android/secrets.properties";
    println!("cargo:rerun-if-changed={FILE}");
    println!("cargo:rerun-if-env-changed=RESOLVER_SEEDS");
    let seeds =
        env::var("RESOLVER_SEEDS").ok().filter(|seeds| !seeds.trim().is_empty()).or_else(|| {
            let file = fs::read_to_string(FILE).ok()?;
            file.lines().find_map(|line| line.strip_prefix("RESOLVER_SEEDS=")).map(str::to_owned)
        });
    let seeds = seeds.expect("set RESOLVER_SEEDS, or put it in android/secrets.properties");
    println!("cargo:rustc-env=RESOLVER_SEEDS={}", seeds.trim().replace('\n', "\\n"));
}
