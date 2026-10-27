//! The pass that turns a profile into the config the core runs. Each rule rewrites its own part of
//! the config and records what it changed of the profile; the rules run once, in [`RULES`] order.

mod api;
mod cache_file;
mod inbounds;
mod log;

use std::path::Path;

use serde_json::Value;

use crate::{Config, Overrides};

pub use api::API_SERVICE_TAG;
pub use inbounds::SYSTEM_PROXY_TAG;

/// What one process start decides.
#[derive(Debug, Clone)]
pub struct Context<'a> {
    /// With the ports bound and the secret set.
    pub overrides: &'a Overrides,
    pub cache_file: &'a Path,
}

/// What the rules record while rewriting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub rewrites: Vec<Rewrite>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub config: Config,
    pub report: Report,
}

type Rule = fn(&mut Config, &Context, &mut Report);

const RULES: [Rule; 4] = [api::apply, inbounds::apply, log::apply, cache_file::apply];

pub fn apply(mut config: Config, ctx: &Context) -> Output {
    let mut report = Report::default();
    for rule in RULES {
        rule(&mut config, ctx, &mut report);
    }
    Output { config, report }
}

/// One change to the profile, reported so the user knows why the running config differs from
/// it. Indices are the profile's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rewrite {
    RemovedApiTls { service: usize },
    RemovedTun { inbound: usize },
    DisabledSetSystemProxy { inbound: usize },
    RemovedLogOutput { output: String },
    MovedCacheFile { from: Option<String>, to: String },
}

/// One JSON Patch (RFC 6902) operation per change, at a JSON Pointer into the profile:
/// `remove /inbounds/0`, `replace /experimental/cache_file/path "/…/cache.db"`.
impl std::fmt::Display for Rewrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RemovedApiTls { service } => write!(f, "remove /services/{service}/tls"),
            Self::RemovedTun { inbound } => write!(f, "remove /inbounds/{inbound}"),
            Self::DisabledSetSystemProxy { inbound } => write!(f, "remove /inbounds/{inbound}/set_system_proxy"),
            Self::RemovedLogOutput { .. } => write!(f, "remove /log/output"),
            Self::MovedCacheFile { from, to } => {
                let op = if from.is_some() { "replace" } else { "add" };
                write!(f, "{op} /experimental/cache_file/path {}", Value::from(to.as_str()))
            }
        }
    }
}

/// `base`, or `base-2`, `base-3`… if taken.
fn free_tag(base: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base}-{n}") }).find(|tag| !taken(tag)).expect("a free tag")
}

fn listen(lan: bool) -> &'static str {
    if lan { "0.0.0.0" } else { "127.0.0.1" }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::path::Path;

    use serde_json::Value;

    use super::{Context, Rewrite, apply};
    use crate::{ApiOverrides, Config, Overrides};

    pub const CACHE_FILE: &str = "/Library/Application Support/gpui-box/core/cache.db";

    pub fn overrides() -> Overrides {
        Overrides { proxy_port: 7890, api: ApiOverrides { port: 9090, secret: "s3cret".into(), ..Default::default() }, ..Default::default() }
    }

    pub fn rewrite_with(profile: &str, overrides: &Overrides) -> (Value, Vec<Rewrite>) {
        let output = apply(Config::parse(profile).unwrap(), &Context { overrides, cache_file: Path::new(CACHE_FILE) });
        (serde_json::from_str(&output.config.to_json()).unwrap(), output.report.rewrites)
    }

    pub fn rewrite(profile: &str) -> (Value, Vec<Rewrite>) {
        rewrite_with(profile, &overrides())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::testing::rewrite;

    #[test]
    fn minimal_profile_gets_the_api_service_and_the_proxy_inbound() {
        let (out, rewrites) = rewrite(r#"{"outbounds": [{"type": "direct"}]}"#);
        assert_eq!(
            out,
            json!({
                "inbounds": [{"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}],
                "services": [{"type": "api", "tag": "gpui-box-api", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret"}],
                "outbounds": [{"type": "direct"}],
            })
        );
        assert!(rewrites.is_empty());
    }

    #[test]
    fn accepts_comments_like_sing_box() {
        let (out, _) = rewrite("{\n  // line comment\n  \"route\": {\"final\": \"direct\" /* block */}\n}");
        assert_eq!(out["route"], json!({"final": "direct"}));
    }

    #[test]
    fn unknown_sections_round_trip_unchanged() {
        let profile = json!({
            "dns": {"servers": [{"type": "local", "tag": "local"}], "strategy": "prefer_ipv4"},
            "route": {"rules": [{"action": "sniff"}, {"protocol": "dns", "action": "hijack-dns"}], "auto_detect_interface": true},
            "outbounds": [{"type": "selector", "tag": "proxy", "outbounds": ["a", "b"]}]
        });
        let (out, _) = rewrite(&profile.to_string());
        for key in ["dns", "route", "outbounds"] {
            assert_eq!(out[key], profile[key], "{key}");
        }
    }
}
