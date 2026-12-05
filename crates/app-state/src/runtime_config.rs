use similar::TextDiff;
use singbox_config::Config;

use crate::{Error, ErrorKind};

pub const PATH: &str = "config.json";

/// A unified diff from the profile to its runtime config with every line as context.
pub fn patch(config_json: &str, runtime_json: &str) -> Result<String, Error> {
    // Both sides through one serializer: comments, key order and layout are not rewrites.
    let normalize = |text: &str| Config::parse(text).map(|c| c.to_json() + "\n").map_err(|e| Error::new(ErrorKind::InvalidProfile, e.to_string()));
    let (profile, runtime) = (normalize(config_json)?, normalize(runtime_json)?);
    let context = profile.lines().count().max(runtime.lines().count());
    Ok(TextDiff::from_lines(&profile, &runtime).unified_diff().context_radius(context).header(PATH, PATH).to_string())
}

#[cfg(test)]
mod tests {
    use singbox_config::rewrite::{self, Context};
    use singbox_config::{ApiOverrides, Overrides};

    use super::*;

    fn runtime(profile: &str) -> String {
        runtime_with(profile, false)
    }

    fn runtime_with(profile: &str, tun: bool) -> String {
        let overrides = Overrides { proxy_port: 7890, api: ApiOverrides { port: 9090, secret: "s3cret".into(), ..Default::default() }, ..Default::default() };
        let cache = std::path::Path::new("/work/cache.db");
        rewrite::apply(Config::parse(profile).unwrap(), &Context { overrides: &overrides, tun, cache_file: cache }).config.to_json()
    }

    fn changes(patch: &str) -> (Vec<&str>, Vec<&str>, usize) {
        let body = patch.lines().filter(|l| !l.starts_with("---") && !l.starts_with("+++") && !l.starts_with("@@"));
        let (mut added, mut removed, mut kept) = (Vec::new(), Vec::new(), 0);
        for line in body {
            match line.split_at(1) {
                ("+", rest) => added.push(rest.trim().trim_end_matches(',')),
                ("-", rest) => removed.push(rest.trim().trim_end_matches(',')),
                _ => kept += 1,
            }
        }
        (added, removed, kept)
    }

    #[test]
    fn shows_only_the_rewrites_of_a_commented_reordered_profile() {
        let profile = r#"{
            // outbounds first, tag before type
            "outbounds": [{"tag": "out", "type": "direct"}],
            "log": {"level": "info", "output": "box.log"},
            "inbounds": [{"tag": "in", "type": "socks", "listen_port": 1080, "set_system_proxy": true}]
        }"#;
        let patch = patch(profile, &runtime(profile)).unwrap();
        let (added, removed, _) = changes(&patch);
        assert_eq!(removed, [r#""output": "box.log""#, r#""set_system_proxy": true"#], "{patch}");
        assert!(added.contains(&r#""type": "mixed""#) && added.contains(&r#""secret": "s3cret""#), "{patch}");
        assert!(!added.iter().any(|l| l.contains("direct")), "unchanged lines are not added: {patch}");
    }

    #[test]
    fn keys_the_rewrite_keeps_or_overwrites_with_the_same_value_are_no_change() {
        let profile = r#"{
            "inbounds": [{"type": "tun", "interface_name": "utun9", "tag": "tun-in", "stack": "system", "mtu": 9000}],
            "services": [{"type": "api", "secret": "s3cret", "tag": "own", "listen_port": 9090, "listen": "127.0.0.1", "cors": true}]
        }"#;
        let patch = patch(profile, &runtime_with(profile, true)).unwrap();
        let services: Vec<&str> = patch.lines().skip_while(|l| !l.contains(r#""services""#)).take_while(|l| !matches!(&l[1..], "  ]," | "  ]")).collect();
        assert!(services.len() > 5 && services.iter().all(|l| l.starts_with(' ')), "{patch}");
        let (_, removed, _) = changes(&patch);
        assert_eq!(removed, [r#""interface_name": "utun9""#, r#""mtu": 9000"#, "]"], "besides interface_name, only commas change: {patch}");
    }

    #[test]
    fn keeps_every_unchanged_line() {
        let profile = r#"{"outbounds": [{"type": "direct"}, {"type": "block"}], "route": {"rules": [{"outbound": "direct"}]}}"#;
        let runtime = runtime(profile);
        let patch = patch(profile, &runtime).unwrap();
        let (added, _, kept) = changes(&patch);
        assert_eq!(kept + added.len(), runtime.lines().count(), "{patch}");
    }

    #[test]
    fn an_unparsable_side_is_an_invalid_profile() {
        assert_eq!(patch("{", "{}").unwrap_err().kind(), &ErrorKind::InvalidProfile);
    }
}
