//! Rewrites the first `api` service for the GUI (stripping `tls`, since the GUI uses h2c).

use serde_json::{Map, Value};

use super::{ApiChange, Context, Report, Rewrite, free_tag, list, listen};
use crate::{ApiOverrides, Config, Service};

const API_SERVICE_TAG: &str = "monobox-api";
const OWNED_KEYS: [&str; 5] = ["listen", "listen_port", "secret", "access_control_allow_origin", "access_control_allow_private_network"];

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let api = &ctx.overrides.api;
    let index = config.services.iter().position(|service| service.kind == "api").unwrap_or_else(|| {
        let tag = free_tag(API_SERVICE_TAG, |tag| config.services.iter().any(|s| s.tag.as_deref() == Some(tag)));
        let index = config.services.len();
        config.services.push(Service { kind: "api".into(), tag: Some(tag), rest: Map::new() });
        index
    });
    let profile = &mut config.services[index].rest;
    let mut changes = changes(profile, api);
    let removed_tls = profile.shift_remove("tls").is_some();
    let keys = keys(api);
    profile.retain(|key, _| !OWNED_KEYS.contains(&key.as_str()) || keys.contains_key(key));
    profile.extend(keys);
    if api.web_dashboard {
        let dashboard = profile.entry("dashboard").or_insert(Value::Null);
        let url = (!api.web_dashboard_url.is_empty()).then_some(api.web_dashboard_url.as_str());
        enable_dashboard(dashboard, url, &mut changes);
    }
    report.facts.web_dashboard = match profile.get("dashboard") {
        Some(Value::Bool(true) | Value::String(_)) => true,
        Some(Value::Object(options)) => options.get("enabled").and_then(Value::as_bool) == Some(true),
        _ => false,
    };
    report.rewrites.extend(changes.into_iter().map(|change| Rewrite::ApiField { service: index, change }));
    if removed_tls {
        report.rewrites.push(Rewrite::RemovedApiTls { service: index });
    }
}

fn enable_dashboard(dashboard: &mut Value, url: Option<&str>, changes: &mut Vec<ApiChange>) {
    if let Value::Object(options) = dashboard {
        if options.insert("enabled".into(), true.into()) == Some(Value::Bool(false)) {
            changes.push(ApiChange::EnabledDashboard);
        }
        if let Some(url) = url
            && let Some(previous) = options.insert("download_url".into(), url.into())
            && previous != url
        {
            changes.push(ApiChange::ReplacedDashboardDownloadUrl(url.to_owned()));
        }
        return;
    }
    if url.is_none() && matches!(dashboard, Value::Bool(true) | Value::String(_)) {
        return;
    }
    let mut options = Map::new();
    options.insert("enabled".into(), true.into());
    if let Value::String(path) = dashboard {
        options.insert("path".into(), std::mem::take(path).into());
    }
    if let Some(url) = url {
        options.insert("download_url".into(), url.into());
    }
    let explicitly_disabled = *dashboard == Value::Bool(false);
    *dashboard = Value::Object(options);
    if explicitly_disabled {
        changes.push(ApiChange::ReplacedDashboard(dashboard.clone()));
    }
}

fn changes(profile: &Map<String, Value>, api: &ApiOverrides) -> Vec<ApiChange> {
    let mut changes = Vec::new();
    let listen = listen(api.allow_lan);
    if profile.get("listen").is_some_and(|was| was != listen) {
        changes.push(ApiChange::ReplacedListen(listen.to_owned()));
    }
    if profile.get("listen_port").is_some_and(|was| was.as_u64() != Some(u64::from(api.port))) {
        changes.push(ApiChange::ReplacedListenPort(api.port));
    }
    if profile.get("secret").is_some_and(|was| was != api.secret.as_str()) {
        changes.push(ApiChange::ReplacedSecret);
    }
    let origins = list(profile.get("access_control_allow_origin"));
    if !origins.is_empty() && origins != api.allow_origin {
        changes.push(if api.allow_origin.is_empty() { ApiChange::RemovedAllowOrigin } else { ApiChange::ReplacedAllowOrigin(api.allow_origin.clone()) });
    }
    // Unset is `false`.
    let private = profile.get("access_control_allow_private_network");
    if private.is_some_and(|was| *was != Value::Bool(api.allow_private_network)) {
        changes.push(if api.allow_private_network { ApiChange::EnabledAllowPrivateNetwork } else { ApiChange::RemovedAllowPrivateNetwork });
    }
    changes
}

fn keys(api: &ApiOverrides) -> Map<String, Value> {
    let mut keys = Map::new();
    keys.insert("listen".into(), listen(api.allow_lan).into());
    keys.insert("listen_port".into(), api.port.into());
    keys.insert("secret".into(), api.secret.clone().into());
    if !api.allow_origin.is_empty() {
        keys.insert("access_control_allow_origin".into(), api.allow_origin.clone().into());
    }
    if api.allow_private_network {
        keys.insert("access_control_allow_private_network".into(), true.into());
    }
    keys
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{output, overrides, rewrite, rewrite_with};
    use super::*;
    use crate::Overrides;

    #[test]
    fn settings_go_over_the_first_api_service_and_keep_the_rest_of_it() {
        let (out, rewrites) = rewrite(
            r#"{"services": [
                {"type": "resolved", "tag": "dns"},
                {"type": "api", "tag": "remote", "listen": "0.0.0.0", "listen_port": 7990, "secret": "mine",
                 "access_control_allow_origin": ["*"], "tls": {"enabled": true}, "dashboard": {"enabled": true}},
                {"type": "api", "tag": "second", "listen_port": 7991}
            ]}"#,
        );
        assert_eq!(
            out["services"],
            json!([
                {"type": "resolved", "tag": "dns"},
                {"type": "api", "tag": "remote", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret", "dashboard": {"enabled": true}},
                {"type": "api", "tag": "second", "listen_port": 7991}
            ])
        );
        let field = |change| Rewrite::ApiField { service: 1, change };
        assert_eq!(
            rewrites,
            [
                field(ApiChange::ReplacedListen("127.0.0.1".into())),
                field(ApiChange::ReplacedListenPort(9090)),
                field(ApiChange::ReplacedSecret),
                field(ApiChange::RemovedAllowOrigin),
                Rewrite::RemovedApiTls { service: 1 },
            ]
        );
        assert_eq!(
            rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                r#"replace /services/1/listen "127.0.0.1""#,
                "replace /services/1/listen_port 9090",
                "replace /services/1/secret",
                "remove /services/1/access_control_allow_origin",
                "remove /services/1/tls",
            ]
        );
    }

    const DASHBOARD_URL: &str = "https://dashboard.example/download.zip";

    #[test]
    fn dashboard_merges_all_profile_forms_and_reports_the_written_service() {
        let enabled = json!({"enabled": true});
        let with_url = json!({"enabled": true, "download_url": DASHBOARD_URL});
        let custom = json!({"enabled": true, "path": "panel", "http_client": {}, "update_interval": "1h", "download_url": "https://profile.example/panel.zip"});
        let custom_with_url = json!({"enabled": true, "path": "panel", "http_client": {}, "update_interval": "1h", "download_url": DASHBOARD_URL});
        let cases = [
            (None, false, enabled.clone(), with_url.clone()),
            (Some(Value::Null), false, enabled.clone(), with_url.clone()),
            (Some(json!(false)), false, enabled.clone(), with_url.clone()),
            (Some(json!(true)), true, json!(true), with_url.clone()),
            (Some(json!("")), true, json!(""), json!({"enabled": true, "path": "", "download_url": DASHBOARD_URL})),
            (Some(json!("panel")), true, json!("panel"), json!({"enabled": true, "path": "panel", "download_url": DASHBOARD_URL})),
            (Some(custom.clone()), true, custom, custom_with_url),
            (Some(json!({"enabled": false})), false, enabled.clone(), with_url.clone()),
            (Some(json!({})), false, enabled.clone(), with_url.clone()),
            (Some(json!(123)), false, enabled.clone(), with_url.clone()),
            (Some(json!([])), false, enabled, with_url),
        ];
        for (original, profile_enabled, enabled, with_url) in cases {
            let mut service = json!({"type": "api"});
            if let Some(dashboard) = &original {
                service["dashboard"] = dashboard.clone();
            }
            let profile = json!({"services": [service]}).to_string();
            for switch in [false, true] {
                for url in ["", DASHBOARD_URL] {
                    let mut overrides = overrides();
                    overrides.api.web_dashboard = switch;
                    overrides.api.web_dashboard_url = url.into();
                    let out = output(&profile, &overrides);
                    let expected = if !switch { original.as_ref() } else if url.is_empty() { Some(&enabled) } else { Some(&with_url) };
                    assert_eq!(out.config.services[0].rest.get("dashboard"), expected, "{profile}, switch={switch}, url={url}");
                    assert_eq!(out.report.facts.web_dashboard, switch || profile_enabled, "{profile}, switch={switch}, url={url}");
                }
            }
        }
    }

    #[test]
    fn the_appended_api_service_uses_the_dashboard_override() {
        let mut overrides = overrides();
        let off = output("{}", &overrides);
        assert!(!off.report.facts.web_dashboard);
        assert!(!off.config.services[0].rest.contains_key("dashboard"));

        overrides.api.web_dashboard = true;
        overrides.api.web_dashboard_url = DASHBOARD_URL.into();
        let on = output("{}", &overrides);
        assert!(on.report.facts.web_dashboard);
        assert_eq!(on.config.services[0].rest["dashboard"], json!({"enabled": true, "download_url": DASHBOARD_URL}));
        assert!(on.report.rewrites.is_empty());
    }

    #[test]
    fn dashboard_rewrites_preserve_key_order_and_only_touch_the_first_api_service() {
        let profile = r#"{"services":[
            {"type":"api","before":1,"dashboard":{"path":"panel","enabled":false,"download_url":"https://old.example","update_interval":"1h"},"after":2},
            {"type":"api","dashboard":false}
        ]}"#;
        let mut overrides = overrides();
        overrides.api.web_dashboard = true;
        overrides.api.web_dashboard_url = DASHBOARD_URL.into();
        let (out, _) = rewrite_with(profile, &overrides);
        let first = out["services"][0].as_object().unwrap();
        assert_eq!(first.keys().map(String::as_str).collect::<Vec<_>>(), ["type", "before", "dashboard", "after", "listen", "listen_port", "secret"]);
        assert_eq!(first["dashboard"].as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), ["path", "enabled", "download_url", "update_interval"]);
        assert_eq!(out["services"][1], json!({"type": "api", "dashboard": false}));

        overrides.api.web_dashboard = false;
        let out = output(r#"{"services":[{"type":"api","dashboard":false},{"type":"api","dashboard":true}]}"#, &overrides);
        assert!(!out.report.facts.web_dashboard);
    }

    #[test]
    fn only_explicit_dashboard_values_that_change_are_recorded() {
        let mut overrides = overrides();
        overrides.api.web_dashboard = true;
        overrides.api.web_dashboard_url = DASHBOARD_URL.into();
        let profile = r#"{"services":[{"type":"api","dashboard":{"enabled":false,"download_url":"https://old.example"}}]}"#;
        let (_, rewrites) = rewrite_with(profile, &overrides);
        let field = |change| Rewrite::ApiField { service: 0, change };
        assert_eq!(rewrites, [field(ApiChange::EnabledDashboard), field(ApiChange::ReplacedDashboardDownloadUrl(DASHBOARD_URL.into()))]);
        assert_eq!(rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(), [
            "replace /services/0/dashboard/enabled true",
            r#"replace /services/0/dashboard/download_url "https://dashboard.example/download.zip""#,
        ]);

        let (_, rewrites) = rewrite_with(r#"{"services":[{"type":"api","dashboard":false}]}"#, &overrides);
        assert_eq!(rewrites, [field(ApiChange::ReplacedDashboard(json!({"enabled": true, "download_url": DASHBOARD_URL})))]);
        assert_eq!(rewrites[0].to_string(), r#"replace /services/0/dashboard {"enabled":true,"download_url":"https://dashboard.example/download.zip"}"#);

        for dashboard in [Value::Null, json!(true), json!("panel"), json!({}), json!({"enabled": true, "download_url": DASHBOARD_URL})] {
            let service = json!({"type": "api", "dashboard": dashboard}).to_string();
            assert!(api_changes(&service, &overrides).is_empty(), "{service}");
        }
        overrides.api.web_dashboard = false;
        assert!(rewrite_with(profile, &overrides).1.is_empty());
    }

    fn api_changes(service: &str, overrides: &Overrides) -> Vec<ApiChange> {
        let (_, rewrites) = rewrite_with(&format!(r#"{{"services": [{service}]}}"#), overrides);
        rewrites
            .into_iter()
            .map(|rewrite| match rewrite {
                Rewrite::ApiField { service: 0, change } => change,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn all_set() -> Overrides {
        let mut overrides = overrides();
        overrides.api.allow_origin = vec!["https://a.example".into()];
        overrides.api.allow_private_network = true;
        overrides
    }

    #[test]
    fn values_written_as_the_settings_set_them_are_no_change() {
        let same = r#"{"type": "api", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret",
                       "access_control_allow_origin": "https://a.example", "access_control_allow_private_network": true}"#;
        assert_eq!(api_changes(same, &all_set()), []);
        let unset = r#"{"type": "api", "access_control_allow_origin": [], "access_control_allow_private_network": false}"#;
        assert_eq!(api_changes(unset, &overrides()), []);
        assert_eq!(api_changes(r#"{"type": "api"}"#, &all_set()), []);
    }

    #[test]
    fn values_the_settings_replace_are_recorded() {
        let other = r#"{"type": "api", "listen": "::", "listen_port": 1, "secret": "mine",
                        "access_control_allow_origin": ["*"], "access_control_allow_private_network": false}"#;
        assert_eq!(
            api_changes(other, &all_set()),
            [
                ApiChange::ReplacedListen("127.0.0.1".into()),
                ApiChange::ReplacedListenPort(9090),
                ApiChange::ReplacedSecret,
                ApiChange::ReplacedAllowOrigin(vec!["https://a.example".into()]),
                ApiChange::EnabledAllowPrivateNetwork,
            ]
        );
    }

    #[test]
    fn access_settings_the_settings_leave_unset_are_removed() {
        let set = r#"{"type": "api", "access_control_allow_origin": "*", "access_control_allow_private_network": true}"#;
        assert_eq!(api_changes(set, &overrides()), [ApiChange::RemovedAllowOrigin, ApiChange::RemovedAllowPrivateNetwork]);
    }

    #[test]
    fn a_replaced_secret_is_recorded_without_either_secret() {
        let (_, rewrites) = rewrite(r#"{"services": [{"type": "api", "secret": "mine"}]}"#);
        assert_eq!(rewrites, [Rewrite::ApiField { service: 0, change: ApiChange::ReplacedSecret }]);
        for line in [rewrites[0].to_string(), format!("{:?}", rewrites[0])] {
            assert!(!line.contains("s3cret") && !line.contains("mine"), "{line}");
        }
        assert_eq!(rewrites[0].to_string(), "replace /services/0/secret");
    }

    #[test]
    fn lan_and_access_settings_reach_both_listeners() {
        let mut overrides = overrides();
        overrides.allow_lan = true;
        overrides.api.allow_lan = true;
        overrides.api.allow_origin = vec!["*".into()];
        overrides.api.allow_private_network = true;
        let (out, _) = rewrite_with(r#"{"services": [{"type": "resolved", "tag": "monobox-api"}]}"#, &overrides);
        assert_eq!(out["inbounds"][0]["listen"], "0.0.0.0");
        assert_eq!(
            out["services"][1],
            json!({"type": "api", "tag": "monobox-api-2", "listen": "0.0.0.0", "listen_port": 9090, "secret": "s3cret",
                   "access_control_allow_origin": ["*"], "access_control_allow_private_network": true})
        );
    }
}
