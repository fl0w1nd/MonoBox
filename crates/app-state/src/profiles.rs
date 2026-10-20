//! Imported sing-box profiles, kept as files in the user's data directory, plus the few settings
//! the GUI remembers. One built-in profile, [`DEFAULT`], is always there: it lives in the code, not
//! in a file, so it can be neither edited nor removed. helperd never reads these (it runs as root and must stay out of the user's
//! files, TCC); the GUI sends the content.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
pub use singbox_config::{ProxyInbound, ProxyKind};
use singbox_config::Config;

/// The built-in profile's name.
pub const DEFAULT: &str = "默认配置";

/// The built-in profile: a local mixed proxy straight to the internet. It starts without anything
/// imported and is what remains when every imported profile is gone.
const DEFAULT_CONFIG: &str = r#"{
  "log": { "level": "info" },
  "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7890 }],
  "outbounds": [{ "type": "direct", "tag": "direct" }],
  "route": { "final": "direct" }
}
"#;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{0}")]
    Invalid(#[from] singbox_config::Error),
    #[error("no profile named {0}")]
    NotFound(String),
    #[error("{0} is built in and cannot be removed")]
    BuiltIn(String),
    #[error("settings: {0}")]
    Settings(serde_json::Error),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io { path: path.to_owned(), source }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Profile started by Start.
    pub selected: Option<String>,
    /// The user's system proxy switch; the GUI holds a lease while it is on.
    #[serde(default)]
    pub system_proxy: bool,
    /// The proxy group shown on the overview, per profile.
    #[serde(default)]
    pub pinned_groups: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// [`DEFAULT`]: read-only, always listed first.
    pub builtin: bool,
    /// Where the system proxy would point.
    pub proxy_inbound: Option<ProxyInbound>,
}

impl Profile {
    fn new(name: String, builtin: bool, text: Option<&str>) -> Self {
        // A file edited into something invalid still shows up; Start reports why.
        let config = text.and_then(|text| Config::parse(text).ok());
        Self { name, builtin, proxy_inbound: config.as_ref().and_then(Config::proxy_inbound) }
    }
}

pub struct Profiles {
    dir: PathBuf,
}

impl Profiles {
    /// `data_dir` is e.g. `~/Library/Application Support/gpui-box`.
    pub fn open(data_dir: &Path) -> Result<Self, Error> {
        let dir = data_dir.join("profiles");
        std::fs::create_dir_all(&dir).map_err(io(&dir))?;
        Ok(Self { dir })
    }

    /// The built-in profile first, then the imported ones by name.
    pub fn list(&self) -> Result<Vec<Profile>, Error> {
        let mut profiles = Vec::new();
        for entry in std::fs::read_dir(&self.dir).map_err(io(&self.dir))? {
            let path = entry.map_err(io(&self.dir))?.path();
            if path.extension().is_some_and(|e| e == "json") {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                if name != DEFAULT {
                    profiles.push(Profile::new(name, false, std::fs::read_to_string(&path).ok().as_deref()));
                }
            }
        }
        profiles.sort_by_key(|p| p.name.to_lowercase());
        profiles.insert(0, Profile::new(DEFAULT.into(), true, Some(DEFAULT_CONFIG)));
        Ok(profiles)
    }

    /// Copies a profile in after checking that it parses. The name comes from the file name,
    /// with " 2", " 3"… added when taken. Returns the name.
    pub fn import(&self, source: &Path) -> Result<String, Error> {
        let text = std::fs::read_to_string(source).map_err(io(source))?;
        Config::parse(&text)?;
        let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "profile".into());
        let stem = sanitize(&stem);
        let mut name = stem.clone();
        let mut n = 1;
        while name == DEFAULT || self.path(&name).exists() {
            n += 1;
            name = format!("{stem} {n}");
        }
        let path = self.path(&name);
        std::fs::write(&path, text).map_err(io(&path))?;
        Ok(name)
    }

    pub fn read(&self, name: &str) -> Result<String, Error> {
        if name == DEFAULT {
            return Ok(DEFAULT_CONFIG.into());
        }
        let path = self.path(name);
        std::fs::read_to_string(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(name.to_owned()),
            _ => io(&path)(e),
        })
    }

    pub fn remove(&self, name: &str) -> Result<(), Error> {
        if name == DEFAULT {
            return Err(Error::BuiltIn(name.into()));
        }
        let path = self.path(name);
        std::fs::remove_file(&path).map_err(io(&path))
    }

    pub fn settings(&self) -> Settings {
        let path = self.settings_path();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(%error, "unreadable settings, using defaults");
                Settings::default()
            }),
            Err(_) => Settings::default(),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), Error> {
        let path = self.settings_path();
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(settings).map_err(Error::Settings)?;
        std::fs::write(&tmp, bytes).map_err(io(&tmp))?;
        std::fs::rename(&tmp, &path).map_err(io(&path))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.parent().unwrap().join("settings.json")
    }
}

fn sanitize(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if c == '/' || c == ':' || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_start_matches('.').to_owned();
    if cleaned.is_empty() { "profile".into() } else { cleaned }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn import_checks_names_and_summarizes() {
        let data = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        let good = write(
            src.path(),
            "home.json",
            r#"{
                // comments are fine, like in sing-box
                "inbounds": [{"type": "mixed", "listen": "::", "listen_port": 7890}],
                "outbounds": [{"type": "direct"}]
            }"#,
        );
        assert_eq!(profiles.import(&good).unwrap(), "home");
        assert_eq!(profiles.import(&good).unwrap(), "home 2");
        let bad = write(src.path(), "bad.json", "{");
        assert!(matches!(profiles.import(&bad), Err(Error::Invalid(_))));

        let list = profiles.list().unwrap();
        assert_eq!(list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), [DEFAULT, "home", "home 2"]);
        let inbound = list[1].proxy_inbound.as_ref().unwrap();
        assert_eq!((inbound.kind, inbound.host.as_str(), inbound.port), (ProxyKind::Mixed, "127.0.0.1", 7890));
        assert!(profiles.read("home").unwrap().contains("comments are fine"));

        profiles.remove("home 2").unwrap();
        assert!(matches!(profiles.read("home 2"), Err(Error::NotFound(_))));
    }

    #[test]
    fn default_profile_is_built_in() {
        let data = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        let list = profiles.list().unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].builtin && list[0].name == DEFAULT);
        assert_eq!(list[0].proxy_inbound.as_ref().map(|p| p.port), Some(7890));
        Config::parse(&profiles.read(DEFAULT).unwrap()).unwrap();
        assert!(matches!(profiles.remove(DEFAULT), Err(Error::BuiltIn(_))));

        // A file can neither take its name nor replace it.
        let same = write(src.path(), &format!("{DEFAULT}.json"), r#"{"outbounds": []}"#);
        assert_eq!(profiles.import(&same).unwrap(), format!("{DEFAULT} 2"));
        std::fs::copy(&same, data.path().join("profiles").join(format!("{DEFAULT}.json"))).unwrap();
        assert_eq!(profiles.read(DEFAULT).unwrap(), DEFAULT_CONFIG);
        assert_eq!(profiles.list().unwrap().iter().filter(|p| p.name == DEFAULT).count(), 1);
    }

    #[test]
    fn settings_round_trip_and_default() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(profiles.settings(), Settings::default());
        let settings = Settings {
            selected: Some("home".into()),
            system_proxy: true,
            pinned_groups: [("home".into(), "proxy".into())].into(),
        };
        profiles.save_settings(&settings).unwrap();
        assert_eq!(Profiles::open(data.path()).unwrap().settings(), settings);
    }

    #[test]
    fn names_from_odd_files_are_safe() {
        assert_eq!(sanitize("../a:b"), "_a_b");
        assert_eq!(sanitize(".hidden"), "hidden");
        assert_eq!(sanitize("  "), "profile");
    }
}
