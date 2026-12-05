use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    trusted_keys();
}

/// Embeds every `*.pub` minisign public key in `release/` (or `$MONOBOX_RELEASE_KEYS`) as a key
/// the updater trusts.
fn trusted_keys() {
    println!("cargo:rerun-if-env-changed=MONOBOX_RELEASE_KEYS");
    let dir = match env::var_os("MONOBOX_RELEASE_KEYS").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => Path::new(&env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR")).join("../../release"),
    };
    let mut keys = Vec::new();
    // Cargo reruns a build script on every build while a watched path does not exist, which
    // would rebuild this crate each time, so a missing directory is not watched: creating it
    // takes a rebuild of this crate.
    if dir.is_dir() {
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|entry| entry.unwrap_or_else(|e| panic!("{}: {e}", dir.display())).path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "pub"))
            .collect();
        files.sort();
        for file in files {
            let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            minisign_verify::PublicKey::decode(&text).unwrap_or_else(|e| panic!("{}: not a minisign public key: {e}", file.display()));
            let key = text.lines().nth(1).expect("decoded keys have a second line").trim().to_owned();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    let out = Path::new(&env::var_os("OUT_DIR").expect("OUT_DIR")).join("trusted_keys.rs");
    fs::write(&out, format!("const TRUSTED_KEYS: &[&str] = &{keys:?};\n")).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
}
