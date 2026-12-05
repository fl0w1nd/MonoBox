use std::{env, fs, path::PathBuf};

const VS_FF_PRERELEASE: u32 = 0x2;
const RELEASE_BUILD: u16 = u16::MAX;
const PRERELEASE_STAGES: [&str; 3] = ["alpha", "beta", "rc"];
const PRERELEASE_NUMBER_LIMIT: u16 = 10_000;

/// Fourth VERSIONINFO component. Windows compares the four numbers, so it orders
/// `alpha.N` < `beta.N` < `rc.N` below the release of the same `major.minor.patch`.
fn build_component(pre: &str) -> Result<u16, String> {
    if pre.is_empty() {
        return Ok(RELEASE_BUILD);
    }
    let invalid = || {
        format!(
            "pre-release {pre:?} is not alpha.N, beta.N or rc.N with N < {PRERELEASE_NUMBER_LIMIT}"
        )
    };
    let (stage, number) = pre.split_once('.').ok_or_else(invalid)?;
    let stage = PRERELEASE_STAGES
        .iter()
        .position(|s| *s == stage)
        .ok_or_else(invalid)?;
    let leading_zero = number.len() > 1 && number.starts_with('0');
    if leading_zero || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let number = number
        .parse::<u16>()
        .ok()
        .filter(|n| *n < PRERELEASE_NUMBER_LIMIT)
        .ok_or_else(invalid)?;
    Ok((stage as u16 + 1) * PRERELEASE_NUMBER_LIMIT + number)
}

/// The `[workspace.package]` version, the app's: the helper, whose own crate version stays fixed,
/// carries it too.
fn workspace_version() -> String {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
        .join("../../Cargo.toml");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let text = fs::read_to_string(&manifest)
        .unwrap_or_else(|error| panic!("{}: {error}", manifest.display()));
    let table: toml::Table = text
        .parse()
        .unwrap_or_else(|error| panic!("{}: {error}", manifest.display()));
    table
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(toml::Value::as_str)
        .expect("[workspace.package] version in the workspace manifest")
        .to_owned()
}

/// `X.Y.Z` or `X.Y.Z-<pre>`: the three numbers and the pre-release.
fn numbers(version: &str) -> Result<([u16; 3], &str), String> {
    if version.contains('+') {
        return Err("build metadata has no VERSIONINFO mapping".into());
    }
    let (core, pre) = version.split_once('-').unwrap_or((version, ""));
    let parts: Vec<&str> = core.split('.').collect();
    let [major, minor, patch] = parts[..] else {
        return Err("not X.Y.Z".into());
    };
    let number = |part: &str| {
        let leading_zero = part.len() > 1 && part.starts_with('0');
        (!leading_zero && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u16>().ok())
            .flatten()
            .ok_or_else(|| format!("{part:?} is not a number below 65536 without leading zeros"))
    };
    Ok(([number(major)?, number(minor)?, number(patch)?], pre))
}

pub fn compile(name: &str, display_name: &str, icon: Option<&std::path::Path>) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let version = workspace_version();
    let ([major, minor, patch], pre) =
        numbers(&version).unwrap_or_else(|error| panic!("version {version}: {error}"));
    let build = build_component(pre).unwrap_or_else(|error| panic!("version {version}: {error}"));
    let flags = if pre.is_empty() { 0 } else { VS_FF_PRERELEASE };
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
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS {flags:#x}L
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_split_into_numbers_and_pre_release() {
        assert_eq!(numbers("1.2.3"), Ok(([1, 2, 3], "")));
        assert_eq!(numbers("0.0.1-beta.2"), Ok(([0, 0, 1], "beta.2")));
        assert_eq!(numbers("65535.0.0"), Ok(([65535, 0, 0], "")));
        for version in ["1.2", "1.2.3.4", "01.2.3", "1.2.x", "1..3", "65536.0.0", "1.2.3+build", ""] {
            assert!(numbers(version).is_err(), "{version}");
        }
    }

    #[test]
    fn release_is_the_highest_build() {
        assert_eq!(build_component(""), Ok(u16::MAX));
    }

    #[test]
    fn prereleases_order_below_release() {
        let order = [
            "alpha.0",
            "alpha.1",
            "alpha.9999",
            "beta.0",
            "beta.1",
            "beta.2",
            "beta.10",
            "rc.1",
            "rc.9999",
            "",
        ];
        let builds = order.map(|pre| build_component(pre).unwrap());
        assert!(
            builds.windows(2).all(|pair| pair[0] < pair[1]),
            "{builds:?}"
        );
        assert_eq!(build_component("beta.1"), Ok(20_001));
    }

    #[test]
    fn rejects_unmapped_prereleases() {
        for pre in [
            "beta",
            "beta.",
            ".1",
            "beta.x",
            "beta.1.2",
            "beta.-1",
            "beta.+1",
            "beta.01",
            "beta.10000",
            "beta.65536",
            "Beta.1",
            "gamma.1",
            "dev.1",
            "rc1",
        ] {
            assert!(build_component(pre).is_err(), "{pre}");
        }
    }
}
