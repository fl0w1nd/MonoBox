//! Windows executable resources shared by the application and helper build scripts.

use std::{env, fs, path::PathBuf};

pub fn compile(name: &str, display_name: &str, icon: Option<&std::path::Path>) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let [major, minor, patch] = ["MAJOR", "MINOR", "PATCH"].map(|part| {
        env::var(format!("CARGO_PKG_VERSION_{part}"))
            .expect("package version component")
            .parse::<u16>()
            .expect("version component fits in WORD")
    });
    let mut source = String::from("LANGUAGE 0x09, 0x01\n");
    if let Some(icon) = icon {
        // GPUI loads the executable's icon resource with ID 1 for its window class.
        source.push_str(&format!(
            "1 ICON \"{}\"\n",
            icon.display().to_string().replace('\\', "/")
        ));
    }
    source.push_str(&format!(
        r#"1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "{display_name}\0"
            VALUE "ProductName", "{display_name}\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "ProductVersion", "{version}\0"
            VALUE "OriginalFilename", "{name}.exe\0"
            VALUE "InternalName", "{name}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
    ));
    let resource = out.join(format!("{name}.rc"));
    fs::write(&resource, source).expect("write executable resources");
    if env::var("HOST").expect("HOST").contains("windows") {
        embed_resource::compile(resource, embed_resource::NONE)
            .manifest_optional()
            .expect("compile executable resources");
    } else {
        let target = env::var("TARGET").expect("TARGET");
        let compiler = env::var_os(format!("RC_{target}"))
            .or_else(|| env::var_os(format!("RC_{}", target.replace('-', "_"))))
            .or_else(|| env::var_os("RC"))
            .unwrap_or_else(|| "llvm-rc".into());
        let compiled = out.join(format!("{name}.res"));
        let output = std::process::Command::new(compiler)
            .arg("/no-preprocess")
            .arg("/fo")
            .arg(&compiled)
            .arg("--")
            .arg(resource)
            .output()
            .expect("run resource compiler");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        println!("cargo:rustc-link-arg={}", compiled.display());
    }
}
