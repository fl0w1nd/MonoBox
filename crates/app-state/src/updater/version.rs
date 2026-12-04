use std::fmt;
use std::str::FromStr;

const RELEASE: u16 = u16::MAX;
const STAGES: [&str; 3] = ["alpha", "beta", "rc"];
const STAGE_STEP: u16 = 10_000;

/// An app version `X.Y.Z[-(alpha|beta|rc).N]`, ordered by the four numbers of its Windows
/// VERSIONINFO version: the same versions and order as `scripts/release/version.sh` and
/// `crates/winres`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    build: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("version {0:?} is not X.Y.Z or X.Y.Z-(alpha|beta|rc).N with X, Y, Z <= 65535 and N < 10000")]
pub struct ParseError(String);

impl Version {
    pub fn current() -> Self {
        env!("CARGO_PKG_VERSION").parse().expect("the package version is a release version")
    }

    pub fn is_prerelease(self) -> bool {
        self.build != RELEASE
    }
}

/// A decimal without leading zeros of at most `digits` digits.
fn number(text: &str, digits: usize) -> Option<u32> {
    let plain = !text.is_empty() && text.len() <= digits && text.bytes().all(|b| b.is_ascii_digit());
    (plain && (text == "0" || !text.starts_with('0'))).then(|| text.parse().ok()).flatten()
}

impl FromStr for Version {
    type Err = ParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || ParseError(text.to_owned());
        let (release, pre) = match text.split_once('-') {
            Some((release, pre)) => (release, Some(pre)),
            None => (text, None),
        };
        let mut parts = release.split('.');
        let mut part = || parts.next().and_then(|part| number(part, 5)).and_then(|n| u16::try_from(n).ok()).ok_or_else(invalid);
        let (major, minor, patch) = (part()?, part()?, part()?);
        if parts.next().is_some() {
            return Err(invalid());
        }
        let build = match pre {
            None => RELEASE,
            Some(pre) => {
                let (stage, n) = pre.split_once('.').ok_or_else(invalid)?;
                let stage = STAGES.iter().position(|s| *s == stage).ok_or_else(invalid)? as u16;
                let n = number(n, 4).ok_or_else(invalid)? as u16;
                (stage + 1) * STAGE_STEP + n
            }
        };
        Ok(Self { major, minor, patch, build })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if self.is_prerelease() {
            let stage = STAGES[usize::from(self.build / STAGE_STEP - 1)];
            write!(f, "-{stage}.{}", self.build % STAGE_STEP)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        text.parse().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn versions_ascend_as_the_release_scripts_order_them() {
        let order = [
            "0.0.0",
            "0.1.0-alpha.0",
            "0.1.0-alpha.9999",
            "0.1.0-beta.0",
            "0.1.0-beta.2",
            "0.1.0-beta.10",
            "0.1.0-rc.1",
            "0.1.0",
            "0.1.1-alpha.1",
            "0.1.1",
            "0.2.0",
            "0.10.0",
            "1.0.0-rc.1",
            "1.0.0",
            "65535.65535.65535",
        ];
        let versions = order.map(v);
        for pair in versions.windows(2) {
            assert!(pair[0] < pair[1], "{} < {}", pair[0], pair[1]);
        }
        for text in order {
            assert_eq!(v(text).to_string(), text);
        }
        assert_eq!(v("1.2.3"), v("1.2.3"));
        assert!(v("1.2.3-beta.1").is_prerelease() && !v("1.2.3").is_prerelease());
    }

    #[test]
    fn versions_outside_the_release_grammar_are_rejected() {
        for text in [
            "", "1", "1.2", "1.2.3.4", "v1.2.3", " 1.2.3", "1.2.3 ", "01.2.3", "1.02.3", "1.2.03", "+1.2.3",
            "-1.2.3", "1.2.3-", "1.2.3-beta", "1.2.3-beta.", "1.2.3-beta.01", "1.2.3-beta.10000",
            "1.2.3-beta.1.2", "1.2.3-Beta.1", "1.2.3-dev.1", "1.2.3-rc1", "1.2.3+build", "1.2.3-beta.1+build",
            "65536.0.0", "0.65536.0", "0.0.99999", "100000.0.0", "1.2.x",
        ] {
            assert!(text.parse::<Version>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn the_package_version_parses() {
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
