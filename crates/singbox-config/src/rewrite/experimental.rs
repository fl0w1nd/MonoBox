use serde_json::{Map, Value};

use super::{Context, Object, Report, Rewrite};
use crate::{CacheFileOverrides, ClashApiOverrides, Config, Experimental};

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let experimental = &mut config.experimental.get_or_insert_with(Experimental::default).rest;
    cache_file(section(experimental, "cache_file", &mut report.rewrites), &ctx.overrides.cache_file);
    if let Some(enabled) = ctx.overrides.unified_delay {
        section(experimental, "unified_delay", &mut report.rewrites).set("enabled", enabled);
    }
    if ctx.overrides.clash_api != ClashApiOverrides::default() {
        clash_api(section(experimental, "clash_api", &mut report.rewrites), &ctx.overrides.clash_api);
    }
}

fn section<'a>(experimental: &'a mut Map<String, Value>, key: &str, rewrites: &'a mut Vec<Rewrite>) -> Object<'a> {
    let section = experimental.entry(key).or_insert(Value::Null);
    if !section.is_object() {
        *section = Map::new().into();
    }
    Object { fields: section.as_object_mut().expect("an object"), pointer: format!("/experimental/{key}"), rewrites }
}

fn cache_file(mut file: Object, overrides: &CacheFileOverrides) {
    file.set("enabled", true);
    set_text(&mut file, "path", &overrides.path);
    for (key, value) in [
        ("store_dns", overrides.store_dns.map(Value::from)),
        ("store_fakeip", overrides.store_fakeip.map(Value::from)),
        // sing-box reads MB as MiB here and rejects MiB.
        ("buffer_size", overrides.buffer_size_mib.map(|size| format!("{size}MB").into())),
        ("flush_interval", overrides.flush_interval_seconds.map(|seconds| format!("{seconds}s").into())),
    ] {
        if let Some(value) = value {
            file.set(key, value);
        }
    }
}

fn clash_api(mut api: Object, overrides: &ClashApiOverrides) {
    set_text(&mut api, "external_controller", &overrides.external_controller);
    if !overrides.secret.is_empty() {
        api.set_secret("secret", &overrides.secret);
    }
    set_text(&mut api, "default_mode", &overrides.default_mode);
    if !overrides.allow_origin.is_empty() {
        api.set("access_control_allow_origin", overrides.allow_origin.clone());
    }
    if let Some(allow) = overrides.allow_private_network {
        api.set("access_control_allow_private_network", allow);
    }
    set_text(&mut api, "external_ui", &overrides.external_ui);
    set_text(&mut api, "external_ui_download_url", &overrides.external_ui_download_url);
    set_text(&mut api, "external_ui_download_detour", &overrides.external_ui_download_detour);
}

fn set_text(object: &mut Object, key: &str, text: &str) {
    if !text.is_empty() {
        object.set(key, text);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{overrides, rewrite, rewrite_with};
    use super::*;
    use crate::Overrides;

    fn records(rewrites: &[Rewrite]) -> Vec<String> {
        rewrites.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_cache_file_is_always_enabled_and_keeps_the_profiles_options() {
        let (out, rewrites) = rewrite(r#"{"experimental": {"cache_file": {"enabled": false, "path": "~/own.db", "store_dns": false, "cache_id": "x"}}}"#);
        assert_eq!(out["experimental"]["cache_file"], json!({"enabled": true, "path": "~/own.db", "store_dns": true, "cache_id": "x"}));
        assert_eq!(records(&rewrites), ["replace /experimental/cache_file/enabled true", "replace /experimental/cache_file/store_dns true"]);

        let mut overrides = overrides();
        overrides.cache_file = CacheFileOverrides {
            path: "/data/cache.db".into(),
            store_dns: None,
            store_fakeip: Some(true),
            buffer_size_mib: Some(2),
            flush_interval_seconds: Some(30),
        };
        let written = json!({"enabled": true, "path": "/data/cache.db", "store_fakeip": true, "buffer_size": "2MB", "flush_interval": "30s"});
        for profile in ["{}", r#"{"experimental": {"cache_file": null}}"#] {
            let (out, rewrites) = rewrite_with(profile, &overrides);
            assert_eq!(out["experimental"]["cache_file"], written);
            assert!(rewrites.is_empty());
        }
    }

    #[test]
    fn unified_delay_is_left_to_the_profile_once_removed() {
        for (set, own, expected) in [
            (Some(true), json!({"enabled": false}), json!({"enabled": true})),
            (Some(false), json!(null), json!({"enabled": false})),
            (None, json!({"enabled": false}), json!({"enabled": false})),
        ] {
            let overrides = Overrides { unified_delay: set, ..overrides() };
            let (out, _) = rewrite_with(&json!({"experimental": {"unified_delay": own}}).to_string(), &overrides);
            assert_eq!(out["experimental"]["unified_delay"], expected);
        }
        let (out, _) = rewrite_with("{}", &Overrides { unified_delay: None, ..overrides() });
        assert_eq!(out["experimental"].get("unified_delay"), None);
    }

    #[test]
    fn the_clash_api_is_written_only_with_the_added_options() {
        let own = json!({"external_controller": "127.0.0.1:9090", "secret": "mine", "default_mode": "Global"});
        let profile = json!({"experimental": {"clash_api": own}}).to_string();
        let (out, rewrites) = rewrite(&profile);
        assert_eq!(out["experimental"]["clash_api"], own);
        assert!(rewrites.is_empty());
        assert_eq!(rewrite("{}").0["experimental"].get("clash_api"), None);

        let mut overrides = overrides();
        overrides.clash_api.default_mode = "Rule".into();
        overrides.clash_api.secret = "gui".into();
        let (out, rewrites) = rewrite_with(&profile, &overrides);
        assert_eq!(out["experimental"]["clash_api"], json!({"external_controller": "127.0.0.1:9090", "secret": "gui", "default_mode": "Rule"}));
        assert_eq!(records(&rewrites), ["replace /experimental/clash_api/secret", r#"replace /experimental/clash_api/default_mode "Rule""#]);

        overrides.clash_api = ClashApiOverrides {
            external_controller: "127.0.0.1:9091".into(),
            secret: "gui".into(),
            default_mode: "Rule".into(),
            allow_origin: vec!["*".into()],
            allow_private_network: Some(true),
            external_ui: "ui".into(),
            external_ui_download_url: "https://example.com/ui.zip".into(),
            external_ui_download_detour: "direct".into(),
        };
        assert_eq!(
            rewrite_with("{}", &overrides).0["experimental"]["clash_api"],
            json!({
                "external_controller": "127.0.0.1:9091", "secret": "gui", "default_mode": "Rule", "access_control_allow_origin": ["*"],
                "access_control_allow_private_network": true, "external_ui": "ui", "external_ui_download_url": "https://example.com/ui.zip",
                "external_ui_download_detour": "direct",
            })
        );
    }
}
