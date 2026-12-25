use serde_json::{Map, Value};

use super::{Context, Report, Rewrite};
use crate::{Config, DnsQueryLogOverrides, Experimental};

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let options = options(&ctx.overrides.dns_query_log);
    let experimental = config.experimental.get_or_insert_with(Experimental::default);
    if experimental.dns_query_log.replace(options.clone()).is_some_and(|was| was != options) {
        report.rewrites.push(Rewrite::replaced("/experimental/dns_query_log", options));
    }
}

fn options(log: &DnsQueryLogOverrides) -> Value {
    let mut options = Map::new();
    options.insert("enabled".into(), log.enabled.into());
    if log.enabled {
        options.insert("memory_only".into(), log.memory_only.into());
        options.insert("memory_size".into(), log.memory_size.into());
        if !log.memory_only {
            options.insert("retention".into(), format!("{}h", log.retention_hours).into());
            // sing-box reads MB as MiB here and rejects MiB.
            options.insert("max_size".into(), format!("{}MB", log.max_size_mib).into());
            options.insert("flush_interval".into(), format!("{}s", log.flush_interval_seconds).into());
        }
    }
    options.into()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{overrides, rewrite_with};
    use super::*;
    use crate::Overrides;

    fn with(change: impl FnOnce(&mut DnsQueryLogOverrides)) -> Overrides {
        let mut overrides = overrides();
        change(&mut overrides.dns_query_log);
        overrides
    }

    fn written(overrides: &Overrides) -> Value {
        rewrite_with("{}", overrides).0["experimental"]["dns_query_log"].clone()
    }

    #[test]
    fn each_mode_writes_the_options_it_uses() {
        assert_eq!(written(&with(|_| {})), json!({"enabled": true, "memory_only": true, "memory_size": 1000}));
        assert_eq!(written(&with(|log| log.enabled = false)), json!({"enabled": false}));
        assert_eq!(
            written(&with(|log| log.memory_only = false)),
            json!({
                "enabled": true, "memory_only": false, "memory_size": 1000, "retention": "24h", "max_size": "64MB", "flush_interval": "30s",
            })
        );
        let custom = with(|log| {
            *log = DnsQueryLogOverrides {
                enabled: true,
                memory_only: false,
                memory_size: 5,
                retention_hours: 1,
                max_size_mib: 2,
                flush_interval_seconds: 3,
            }
        });
        assert_eq!(
            written(&custom),
            json!({
                "enabled": true, "memory_only": false, "memory_size": 5, "retention": "1h", "max_size": "2MB", "flush_interval": "3s",
            })
        );
    }

    #[test]
    fn settings_replace_the_whole_object_and_keep_the_other_experimental_options() {
        let profile = r#"{"experimental": {
            "cache_file": {"enabled": true, "store_dns": true},
            "unified_delay": {"enabled": true},
            "dns_query_log": {"enabled": true, "path": "/mine", "retention": "1h", "max_size": "1MB", "flush_interval": "1s", "memory_size": 9},
            "clash_api": {"external_controller": "127.0.0.1:9999"}
        }}"#;
        for overrides in [with(|_| {}), with(|log| log.enabled = false), with(|log| log.memory_only = false)] {
            let expected = options(&overrides.dns_query_log);
            let (out, rewrites) = rewrite_with(profile, &overrides);
            assert_eq!(
                out["experimental"],
                json!({
                    "cache_file": {"enabled": true, "store_dns": true}, "unified_delay": {"enabled": true},
                    "clash_api": {"external_controller": "127.0.0.1:9999"}, "dns_query_log": expected,
                })
            );
            assert_eq!(rewrites, [Rewrite::replaced("/experimental/dns_query_log", expected)]);
        }
        let (_, rewrites) = rewrite_with(profile, &with(|log| log.enabled = false));
        assert_eq!(rewrites[0].to_string(), r#"replace /experimental/dns_query_log {"enabled":false}"#);
    }

    #[test]
    fn a_profile_without_or_with_the_same_options_is_not_reported() {
        for profile in [
            r#"{"experimental": null}"#,
            r#"{"experimental": {"dns_query_log": null}}"#,
            r#"{"experimental": {"dns_query_log": {"memory_size": 1000, "memory_only": true, "enabled": true}}}"#,
        ] {
            let (out, rewrites) = rewrite_with(profile, &overrides());
            assert_eq!(out["experimental"]["dns_query_log"]["memory_size"], 1000, "{profile}");
            assert!(rewrites.is_empty(), "{profile}");
        }
    }
}
