use std::fs;

fn main() {
    let manifest = "../helperd/Cargo.toml";
    println!("cargo:rerun-if-changed={manifest}");
    let text = fs::read_to_string(manifest).expect("read the helperd manifest");
    let mut package = false;
    let version = text.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('[') {
            package = line == "[package]";
            return None;
        }
        let value = line.strip_prefix("version")?.trim_start().strip_prefix('=')?.trim();
        package.then(|| value.strip_prefix('"')?.strip_suffix('"')).flatten()
    });
    println!("cargo:rustc-env=HELPER_VERSION={}", version.expect("[package] version in the helperd manifest"));
}
