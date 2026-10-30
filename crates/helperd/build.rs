fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    winres::compile("gpui-box-helper", "GPUI-Box Helper", None);
}
