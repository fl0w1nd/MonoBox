use serde_json::{Map, Value, json};

use super::{Context, Object, Report};
use crate::{Config, DnsCacheMode};

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let cache = &ctx.overrides.dns_cache;
    if cache.mode.is_none() && cache.capacity.is_none() {
        return;
    }
    let dns = config.rest.entry("dns").or_insert(Value::Null);
    if dns.is_null() {
        *dns = Map::new().into();
    }
    let Value::Object(fields) = dns else { return };
    let mut dns = Object { fields, pointer: "/dns".into(), rewrites: &mut report.rewrites };
    if let Some(mode) = cache.mode {
        // sing-box rejects optimistic next to disable_cache or disable_expire.
        for (key, value) in [
            ("disable_cache", (mode == DnsCacheMode::Disabled).then(|| true.into())),
            ("disable_expire", (mode == DnsCacheMode::NeverExpire).then(|| true.into())),
            ("optimistic", (mode == DnsCacheMode::Optimistic).then(|| json!({"enabled": true, "timeout": format!("{}h", cache.optimistic_timeout_hours)}))),
        ] {
            match value {
                Some(value) => dns.set(key, value),
                None if is_on(dns.fields.get(key)) => dns.remove(key),
                None => {}
            }
        }
    }
    if let Some(capacity) = cache.capacity {
        dns.set("cache_capacity", capacity);
    }
}

fn is_on(option: Option<&Value>) -> bool {
    option.is_some_and(|option| option.get("enabled").unwrap_or(option) == true)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{overrides, rewrite_with};
    use super::*;

    #[test]
    fn a_mode_leaves_only_its_own_option_on() {
        let profiles = [
            json!({}),
            json!({"disable_cache": true}),
            json!({"disable_expire": true}),
            json!({"optimistic": true}),
            json!({"optimistic": {"enabled": true, "timeout": "1h"}, "disable_cache": false}),
            json!({"optimistic": {"enabled": false}, "disable_cache": true, "disable_expire": true}),
        ];
        for own in profiles {
            for (mode, option) in [
                (DnsCacheMode::Normal, None),
                (DnsCacheMode::Optimistic, Some(("optimistic", json!({"enabled": true, "timeout": "72h"})))),
                (DnsCacheMode::NeverExpire, Some(("disable_expire", json!(true)))),
                (DnsCacheMode::Disabled, Some(("disable_cache", json!(true)))),
            ] {
                let mut overrides = overrides();
                overrides.dns_cache.mode = Some(mode);
                let (out, rewrites) = rewrite_with(&json!({"dns": own}).to_string(), &overrides);
                let on: Vec<_> = ["disable_cache", "disable_expire", "optimistic"].into_iter().filter(|key| is_on(out["dns"].get(key))).collect();
                assert_eq!(on, option.iter().map(|(key, _)| *key).collect::<Vec<_>>(), "{own} {mode:?}");
                if let Some((key, value)) = option {
                    assert_eq!(out["dns"][key], value);
                }
                for rewrite in rewrites {
                    let key = rewrite.pointer.rsplit('/').next().unwrap().to_owned();
                    assert_ne!(own.get(&key), out["dns"].get(&key), "{own} {mode:?} {rewrite}");
                }
            }
        }
    }

    #[test]
    fn the_rest_of_dns_stays() {
        let profile = r#"{"dns": {"servers": [{"type": "local"}], "disable_cache": true, "cache_capacity": 2048, "final": "local"}}"#;
        let mut overrides = overrides();
        assert_eq!(rewrite_with(profile, &overrides).0["dns"], serde_json::from_str::<Value>(profile).unwrap()["dns"]);
        overrides.dns_cache.capacity = Some(4096);
        let (out, rewrites) = rewrite_with(profile, &overrides);
        assert_eq!(out["dns"], json!({"servers": [{"type": "local"}], "disable_cache": true, "cache_capacity": 4096, "final": "local"}));
        assert_eq!(rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(), ["replace /dns/cache_capacity 4096"]);
        assert_eq!(rewrite_with(r#"{"dns": null}"#, &overrides).0["dns"], json!({"cache_capacity": 4096}));
    }
}
