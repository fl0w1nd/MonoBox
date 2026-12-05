fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    winres::compile("monobox-helper", "MonoBox Helper", None);
}
