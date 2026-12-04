use std::collections::BTreeMap;

use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;

use super::{Channel, Version};
use crate::{Error, ErrorKind};

include!(concat!(env!("OUT_DIR"), "/trusted_keys.rs"));

pub const SCHEMA_VERSION: u64 = 1;

/// The minisign public keys built in from `release/*.pub`; a manifest signed by any of them is
/// trusted.
pub fn trusted_keys() -> Vec<PublicKey> {
    TRUSTED_KEYS.iter().map(|key| PublicKey::from_base64(key).expect("build.rs checked the key")).collect()
}

/// An update manifest whose signature, trusted comment, schema and channel were checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    pub channel: Channel,
    pub pub_date: String,
    pub release_url: String,
    pub notes: String,
    pub helper_version: String,
    pub core_version: String,
    pub assets: BTreeMap<String, BTreeMap<String, Asset>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub format: String,
}

#[derive(Deserialize)]
struct Document {
    version: String,
    channel: Channel,
    pub_date: String,
    release_url: String,
    notes: String,
    helper_version: String,
    core_version: String,
    assets: BTreeMap<String, BTreeMap<String, Asset>>,
}

fn invalid(detail: impl Into<String>) -> Error {
    Error::new(ErrorKind::ManifestInvalid, detail)
}

/// Trusts `bytes` only when one of `keys` signed them in prehashed mode, with the trusted comment
/// `gpui-box v<version> <channel>` of the manifest's own version and the requested channel.
pub fn verify(bytes: &[u8], signature: &str, channel: Channel, keys: &[PublicKey]) -> Result<Manifest, Error> {
    if keys.is_empty() {
        return Err(ErrorKind::NoTrustedKeys.into());
    }
    let signature = Signature::decode(signature).map_err(|e| Error::new(ErrorKind::SignatureInvalid, e.to_string()))?;
    // Reports why the key the signature names rejected it, else that no key is that one.
    let mut failure: Option<minisign_verify::Error> = None;
    let verified = keys.iter().any(|key| match key.verify(bytes, &signature, false) {
        Ok(()) => true,
        Err(e) => {
            if failure.as_ref().is_none_or(|f| matches!(f, minisign_verify::Error::UnexpectedKeyId)) {
                failure = Some(e);
            }
            false
        }
    });
    if !verified {
        let detail = failure.map_or_else(String::new, |e| e.to_string());
        return Err(Error::new(ErrorKind::SignatureInvalid, detail));
    }
    let manifest = parse(bytes, channel)?;
    let expected = format!("gpui-box v{} {}", manifest.version, channel.as_str());
    if signature.trusted_comment() != expected {
        return Err(Error::new(ErrorKind::SignatureInvalid, format!("trusted comment {:?}, expected {expected:?}", signature.trusted_comment())));
    }
    Ok(manifest)
}

fn parse(bytes: &[u8], channel: Channel) -> Result<Manifest, Error> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    match value.get("schema_version").and_then(serde_json::Value::as_u64) {
        Some(SCHEMA_VERSION) => {}
        Some(other) => return Err(invalid(format!("schema_version {other}"))),
        None => return Err(invalid("no schema_version")),
    }
    let document: Document = serde_json::from_value(value).map_err(|e| invalid(e.to_string()))?;
    if document.channel != channel {
        return Err(invalid(format!("channel {}, requested {}", document.channel.as_str(), channel.as_str())));
    }
    let version: Version = document.version.parse().map_err(|e: super::version::ParseError| invalid(e.to_string()))?;
    if channel == Channel::Stable && version.is_prerelease() {
        return Err(invalid(format!("pre-release {version} in the stable channel")));
    }
    for (platform, roles) in &document.assets {
        for (role, asset) in roles {
            let well_formed = asset.sha256.len() == 64 && asset.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            let name = file_name(&asset.url);
            let format_fits = format_of(platform, role).is_none_or(|format| asset.format == format && name.as_ref().is_some_and(|name| name.ends_with(&format!(".{format}"))));
            if !well_formed || asset.size == 0 || name.is_none() || !format_fits {
                return Err(invalid(format!("asset {platform}.{role}")));
            }
        }
    }
    Ok(Manifest {
        version,
        channel,
        pub_date: document.pub_date,
        release_url: document.release_url,
        notes: document.notes,
        helper_version: document.helper_version,
        core_version: document.core_version,
        assets: document.assets,
    })
}

/// The format a known asset has to be in, as the installer takes it.
fn format_of(platform: &str, role: &str) -> Option<&'static str> {
    match (platform.split('-').next()?, role) {
        ("macos", "archive") => Some("tar.gz"),
        ("macos", "disk_image") => Some("dmg"),
        ("windows", "archive") => Some("zip"),
        ("windows", "installer") => Some("exe"),
        _ => None,
    }
}

/// The last path segment of an asset URL, when it is a plain file name.
pub fn file_name(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let name = url.path_segments()?.next_back()?;
    let plain = !name.is_empty() && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    plain.then(|| name.to_owned())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) struct Signer {
        pair: minisign::KeyPair,
    }

    impl Signer {
        pub(crate) fn new() -> Self {
            Self { pair: minisign::KeyPair::generate_unencrypted_keypair().unwrap() }
        }

        pub(crate) fn public(&self) -> PublicKey {
            PublicKey::decode(&self.pair.pk.to_box().unwrap().into_string()).unwrap()
        }

        pub(crate) fn sign(&self, bytes: &[u8], trusted_comment: &str) -> String {
            minisign::sign(Some(&self.pair.pk), &self.pair.sk, bytes, Some(trusted_comment), None).unwrap().to_string()
        }
    }

    pub(crate) fn document(version: &str, channel: &str) -> serde_json::Value {
        let asset = |name: &str| serde_json::json!({
            "url": format!("https://github.com/fl0w1nd/gpui-box/releases/download/v{version}/gpui-box-{version}-{name}"),
            "sha256": "0".repeat(64),
            "size": 3,
            "format": if name.ends_with(".tar.gz") { "tar.gz" } else { name.rsplit('.').next().unwrap() },
        });
        serde_json::json!({
            "schema_version": 1,
            "version": version,
            "channel": channel,
            "pub_date": "2026-12-01T08:00:00Z",
            "release_url": format!("https://github.com/fl0w1nd/gpui-box/releases/tag/v{version}"),
            "notes": "## Features\n\n- Update",
            "helper_version": "0.1.0",
            "core_version": "1.15.0",
            "assets": {
                "macos-arm64": { "archive": asset("macos-arm64.tar.gz"), "disk_image": asset("macos-arm64.dmg") },
                "windows-x86_64": { "installer": asset("windows-x86_64-setup.exe"), "archive": asset("windows-x86_64.zip") },
                "windows-aarch64": { "installer": asset("windows-aarch64-setup.exe"), "archive": asset("windows-aarch64.zip") },
            },
        })
    }

    pub(crate) fn signed(signer: &Signer, version: &str, channel: &str) -> (Vec<u8>, String) {
        let bytes = serde_json::to_vec_pretty(&document(version, channel)).unwrap();
        let signature = signer.sign(&bytes, &format!("gpui-box v{version} {channel}"));
        (bytes, signature)
    }

    fn kind(result: Result<Manifest, Error>) -> ErrorKind {
        result.expect_err("rejected").kind().clone()
    }

    #[test]
    fn a_manifest_signed_by_a_trusted_key_is_read() {
        let signer = Signer::new();
        let (bytes, signature) = signed(&signer, "1.2.0", "stable");
        let manifest = verify(&bytes, &signature, Channel::Stable, &[signer.public()]).unwrap();
        assert_eq!(manifest.version.to_string(), "1.2.0");
        assert_eq!(manifest.channel, Channel::Stable);
        assert_eq!(manifest.notes, "## Features\n\n- Update");
        assert_eq!(manifest.assets["windows-x86_64"]["installer"].size, 3);
    }

    #[test]
    fn without_built_in_keys_no_manifest_is_trusted() {
        let signer = Signer::new();
        let (bytes, signature) = signed(&signer, "1.2.0", "stable");
        assert_eq!(kind(verify(&bytes, &signature, Channel::Stable, &[])), ErrorKind::NoTrustedKeys);
        if TRUSTED_KEYS.is_empty() {
            assert!(trusted_keys().is_empty());
            assert_eq!(kind(verify(&bytes, &signature, Channel::Stable, &trusted_keys())), ErrorKind::NoTrustedKeys);
        }
    }

    #[test]
    fn any_of_several_trusted_keys_verifies() {
        let (old, next, other) = (Signer::new(), Signer::new(), Signer::new());
        let keys = [old.public(), next.public()];
        for signer in [&old, &next] {
            let (bytes, signature) = signed(signer, "1.2.0", "beta");
            assert!(verify(&bytes, &signature, Channel::Beta, &keys).is_ok());
        }
        let (bytes, signature) = signed(&other, "1.2.0", "beta");
        assert_eq!(kind(verify(&bytes, &signature, Channel::Beta, &keys)), ErrorKind::SignatureInvalid);
    }

    #[test]
    fn a_changed_manifest_or_signature_is_rejected() {
        let signer = Signer::new();
        let keys = [Signer::new().public(), signer.public()];
        let (bytes, signature) = signed(&signer, "1.2.0", "stable");
        let mut tampered = bytes.clone();
        let at = tampered.windows(5).position(|w| w == b"1.2.0").unwrap();
        tampered[at + 2] = b'9';
        assert_eq!(kind(verify(&tampered, &signature, Channel::Stable, &keys)), ErrorKind::SignatureInvalid);
        let mut appended = bytes.clone();
        appended.push(b'\n');
        assert_eq!(kind(verify(&appended, &signature, Channel::Stable, &keys)), ErrorKind::SignatureInvalid);
        // A trusted comment swapped in from another signature fails the global signature.
        let (_, beta) = signed(&signer, "1.2.0", "beta");
        let mut lines: Vec<&str> = signature.lines().collect();
        lines[2] = beta.lines().nth(2).unwrap();
        assert_eq!(kind(verify(&bytes, &lines.join("\n"), Channel::Stable, &keys)), ErrorKind::SignatureInvalid);
        assert_eq!(kind(verify(&bytes, "not a signature", Channel::Stable, &keys)), ErrorKind::SignatureInvalid);
    }

    #[test]
    fn the_trusted_comment_binds_version_and_channel() {
        let signer = Signer::new();
        let keys = [signer.public()];
        let bytes = serde_json::to_vec(&document("1.2.0", "stable")).unwrap();
        for comment in ["gpui-box v1.1.0 stable", "gpui-box v1.2.0 beta", "gpui-box 1.2.0 stable", "timestamp:1 file:latest.json", "gpui-box v1.2.0 stable "] {
            let signature = signer.sign(&bytes, comment);
            assert_eq!(kind(verify(&bytes, &signature, Channel::Stable, &keys)), ErrorKind::SignatureInvalid, "{comment}");
        }
        assert!(verify(&bytes, &signer.sign(&bytes, "gpui-box v1.2.0 stable"), Channel::Stable, &keys).is_ok());
    }

    #[test]
    fn legacy_signatures_are_rejected() {
        // minisign's own legacy (non-prehashed) test vector: valid, but only in legacy mode.
        let key = PublicKey::from_base64("RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3").unwrap();
        let signature = "untrusted comment: signature from minisign secret key
RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=
trusted comment: timestamp:1555779966\tfile:test
QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";
        key.verify(b"test", &Signature::decode(signature).unwrap(), true).expect("the vector is a valid legacy signature");
        assert_eq!(kind(verify(b"test", signature, Channel::Stable, &[key])), ErrorKind::SignatureInvalid);
    }

    #[test]
    fn schema_channel_and_version_are_checked_after_the_signature() {
        let signer = Signer::new();
        let keys = [signer.public()];
        let sign = |value: serde_json::Value, version: &str, channel: &str| {
            let bytes = serde_json::to_vec(&value).unwrap();
            let signature = signer.sign(&bytes, &format!("gpui-box v{version} {channel}"));
            verify(&bytes, &signature, Channel::Stable, &keys)
        };
        let mut v2 = document("1.2.0", "stable");
        v2["schema_version"] = 2.into();
        assert_eq!(kind(sign(v2, "1.2.0", "stable")), ErrorKind::ManifestInvalid);
        assert_eq!(kind(sign(document("1.2.0", "beta"), "1.2.0", "beta")), ErrorKind::ManifestInvalid);
        assert_eq!(kind(sign(document("1.2.0-beta.1", "stable"), "1.2.0-beta.1", "stable")), ErrorKind::ManifestInvalid);
        assert_eq!(kind(sign(document("1.2", "stable"), "1.2", "stable")), ErrorKind::ManifestInvalid);
        let mut bad_hash = document("1.2.0", "stable");
        bad_hash["assets"]["macos-arm64"]["archive"]["sha256"] = "A".repeat(64).into();
        assert_eq!(kind(sign(bad_hash, "1.2.0", "stable")), ErrorKind::ManifestInvalid);
        let mut bad_name = document("1.2.0", "stable");
        bad_name["assets"]["macos-arm64"]["archive"]["url"] = "https://github.com/x/".into();
        assert_eq!(kind(sign(bad_name, "1.2.0", "stable")), ErrorKind::ManifestInvalid);
        let mut wrong_format = document("1.2.0", "stable");
        wrong_format["assets"]["windows-x86_64"]["installer"]["format"] = "zip".into();
        assert_eq!(kind(sign(wrong_format, "1.2.0", "stable")), ErrorKind::ManifestInvalid);
        let mut wrong_extension = document("1.2.0", "stable");
        wrong_extension["assets"]["macos-arm64"]["archive"]["url"] = "https://github.com/x/gpui-box-1.2.0-macos-arm64.zip".into();
        assert_eq!(kind(sign(wrong_extension, "1.2.0", "stable")), ErrorKind::ManifestInvalid);
        let mut unknown_role = document("1.2.0", "stable");
        unknown_role["assets"]["windows-x86_64"]["msix"] = unknown_role["assets"]["windows-x86_64"]["archive"].clone();
        assert!(verify(&serde_json::to_vec(&unknown_role).unwrap(), &signer.sign(&serde_json::to_vec(&unknown_role).unwrap(), "gpui-box v1.2.0 stable"), Channel::Stable, &keys).is_ok(), "unknown roles are left alone");
        let mut no_schema = document("1.2.0", "stable");
        no_schema.as_object_mut().unwrap().remove("schema_version");
        assert_eq!(kind(sign(no_schema, "1.2.0", "stable")), ErrorKind::ManifestInvalid);
        // Pre-releases are fine in beta.
        let bytes = serde_json::to_vec(&document("1.2.0-beta.1", "beta")).unwrap();
        let signature = signer.sign(&bytes, "gpui-box v1.2.0-beta.1 beta");
        assert!(verify(&bytes, &signature, Channel::Beta, &keys).is_ok());
    }

    #[test]
    fn asset_file_names_are_plain() {
        assert_eq!(file_name("https://github.com/o/r/releases/download/v1.2.0/gpui-box-1.2.0-macos-arm64.tar.gz").as_deref(), Some("gpui-box-1.2.0-macos-arm64.tar.gz"));
        for url in ["https://github.com/", "https://github.com/a/.hidden", "https://github.com/a/b%2F..", "not a url", "https://github.com/a/x%20y.zip"] {
            assert_eq!(file_name(url), None, "{url}");
        }
    }
}
