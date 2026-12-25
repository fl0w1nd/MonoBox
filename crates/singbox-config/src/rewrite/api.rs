use serde_json::{Map, Value};

use super::{Context, Object, Report, Rewrite, free_tag, listen};
use crate::{ApiOverrides, Config, Service};

const API_SERVICE_TAG: &str = "monobox-api";

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let api = &ctx.overrides.api;
    let index = config.overridden_api_service().unwrap_or_else(|| {
        let tag = free_tag(API_SERVICE_TAG, |tag| config.services.iter().any(|s| s.tag.as_deref() == Some(tag)));
        let index = config.services.len();
        config.services.push(Service { kind: "api".into(), tag: Some(tag), rest: Map::new() });
        index
    });
    let mut service = Object { fields: &mut config.services[index].rest, pointer: format!("/services/{index}"), rewrites: &mut report.rewrites };
    service.set("listen", listen(api.allow_lan));
    service.set("listen_port", api.port);
    service.set_secret("secret", &api.secret);
    if !api.allow_origin.is_empty() {
        service.set("access_control_allow_origin", api.allow_origin.clone());
    }
    if let Some(allow) = api.allow_private_network {
        service.set("access_control_allow_private_network", allow);
    }
    service.remove("tls");
    report.facts.web_dashboard = dashboard(service, api);
}

fn dashboard(service: Object, api: &ApiOverrides) -> bool {
    let Object { fields, pointer, rewrites } = service;
    let pointer = format!("{pointer}/dashboard");
    let was_enabled = is_dashboard_enabled(fields.get("dashboard"));
    let enabled = api.web_dashboard.unwrap_or(was_enabled);
    let text = |text: &str| (!text.is_empty()).then(|| Value::from(text));
    let added: Vec<(&str, Value)> = [
        ("download_url", text(&api.web_dashboard_url)),
        ("update_interval", api.web_dashboard_update_hours.map(|hours| format!("{hours}h").into())),
        ("http_client", text(&api.web_dashboard_http_client)),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some((key, value.filter(|_| enabled)?)))
    .collect();
    if enabled == was_enabled && added.is_empty() {
        return enabled;
    }
    let dashboard = fields.entry("dashboard").or_insert(Value::Null);
    let was_object = dashboard.is_object();
    let explicit = matches!(dashboard, Value::Bool(_) | Value::String(_)) && enabled != was_enabled;
    if !was_object {
        let mut options = Map::new();
        if let Value::String(path) = dashboard {
            options.insert("path".into(), std::mem::take(path).into());
        }
        *dashboard = options.into();
    }
    let mut changes = Vec::new();
    let mut options = Object { fields: dashboard.as_object_mut().expect("an object"), pointer: pointer.clone(), rewrites: &mut changes };
    options.set("enabled", enabled);
    for (key, value) in added {
        options.set(key, value);
    }
    if was_object {
        rewrites.append(&mut changes);
    } else if explicit {
        rewrites.push(Rewrite::replaced(pointer, dashboard.clone()));
    }
    enabled
}

fn is_dashboard_enabled(dashboard: Option<&Value>) -> bool {
    match dashboard {
        Some(Value::Bool(enabled)) => *enabled,
        Some(Value::String(_)) => true,
        Some(Value::Object(options)) => options.get("enabled") == Some(&Value::Bool(true)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::Change;
    use super::super::testing::{output, overrides, rewrite, rewrite_with};
    use super::*;
    use crate::Overrides;

    #[test]
    fn settings_go_over_the_first_api_service_and_keep_the_rest_of_it() {
        let (out, rewrites) = rewrite(
            r#"{"services": [
                {"type": "resolved", "tag": "dns"},
                {"type": "api", "tag": "remote", "listen": "0.0.0.0", "listen_port": 7990, "secret": "mine",
                 "access_control_allow_origin": ["*"], "access_control_allow_private_network": true, "tls": {"enabled": true}, "dashboard": {"enabled": true}},
                {"type": "api", "tag": "second", "listen_port": 7991}
            ]}"#,
        );
        assert_eq!(
            out["services"],
            json!([
                {"type": "resolved", "tag": "dns"},
                {"type": "api", "tag": "remote", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret",
                 "access_control_allow_origin": ["*"], "access_control_allow_private_network": true, "dashboard": {"enabled": true}},
                {"type": "api", "tag": "second", "listen_port": 7991}
            ])
        );
        assert_eq!(
            rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                r#"replace /services/1/listen "127.0.0.1""#,
                "replace /services/1/listen_port 9090",
                "replace /services/1/secret",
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
            let disabled = match &original {
                Some(Value::Bool(true)) => Some(json!({"enabled": false})),
                Some(Value::String(path)) => Some(json!({"enabled": false, "path": path})),
                Some(Value::Object(options)) if profile_enabled => {
                    let mut options = options.clone();
                    options["enabled"] = false.into();
                    Some(options.into())
                }
                _ => original.clone(),
            };
            for switch in [None, Some(false), Some(true)] {
                for url in ["", DASHBOARD_URL] {
                    let mut overrides = overrides();
                    overrides.api.web_dashboard = switch;
                    overrides.api.web_dashboard_url = url.into();
                    let out = output(&profile, &overrides);
                    let on = switch.unwrap_or(profile_enabled);
                    let expected = match (on, switch, url) {
                        (true, None, "") => original.as_ref(),
                        (true, _, "") => Some(&enabled),
                        (true, ..) => Some(&with_url),
                        (false, None, _) => original.as_ref(),
                        (false, ..) => disabled.as_ref(),
                    };
                    assert_eq!(out.config.services[0].rest.get("dashboard"), expected, "{profile}, switch={switch:?}, url={url}");
                    assert_eq!(out.report.facts.web_dashboard, on, "{profile}, switch={switch:?}, url={url}");
                }
            }
        }
    }

    #[test]
    fn dashboard_options_need_an_enabled_dashboard() {
        let mut overrides = overrides();
        overrides.api.web_dashboard_update_hours = Some(12);
        overrides.api.web_dashboard_http_client = "direct".into();
        let added = json!({"enabled": true, "update_interval": "12h", "http_client": "direct"});
        for (switch, profile, expected) in [
            (None, "{}", None),
            (Some(false), "{}", None),
            (Some(true), "{}", Some(&added)),
            (None, r#"{"services": [{"type": "api", "dashboard": true}]}"#, Some(&added)),
        ] {
            overrides.api.web_dashboard = switch;
            assert_eq!(output(profile, &overrides).config.services[0].rest.get("dashboard"), expected, "{switch:?} {profile}");
        }
    }

    #[test]
    fn the_appended_api_service_uses_the_dashboard_override() {
        let mut overrides = overrides();
        overrides.api.web_dashboard = None;
        let off = output("{}", &overrides);
        assert!(!off.report.facts.web_dashboard);
        assert!(!off.config.services[0].rest.contains_key("dashboard"));

        overrides.api.web_dashboard = Some(true);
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
        overrides.api.web_dashboard = Some(true);
        overrides.api.web_dashboard_url = DASHBOARD_URL.into();
        let (out, _) = rewrite_with(profile, &overrides);
        let first = out["services"][0].as_object().unwrap();
        assert_eq!(first.keys().map(String::as_str).collect::<Vec<_>>(), ["type", "before", "dashboard", "after", "listen", "listen_port", "secret"]);
        assert_eq!(first["dashboard"].as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), ["path", "enabled", "download_url", "update_interval"]);
        assert_eq!(out["services"][1], json!({"type": "api", "dashboard": false}));

        overrides.api.web_dashboard = Some(false);
        let (out, _) = rewrite_with(r#"{"services":[{"type":"api","dashboard":false},{"type":"api","dashboard":true}]}"#, &overrides);
        assert_eq!((&out["services"][0]["dashboard"], &out["services"][1]["dashboard"]), (&json!(false), &json!(true)));
    }

    #[test]
    fn only_explicit_dashboard_values_that_change_are_recorded() {
        let mut overrides = overrides();
        overrides.api.web_dashboard = Some(true);
        overrides.api.web_dashboard_url = DASHBOARD_URL.into();
        let profile = r#"{"services":[{"type":"api","dashboard":{"enabled":false,"download_url":"https://old.example"}}]}"#;
        let (_, rewrites) = rewrite_with(profile, &overrides);
        assert_eq!(rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(), [
            "replace /services/0/dashboard/enabled true",
            r#"replace /services/0/dashboard/download_url "https://dashboard.example/download.zip""#,
        ]);

        let (_, rewrites) = rewrite_with(r#"{"services":[{"type":"api","dashboard":false}]}"#, &overrides);
        assert_eq!(rewrites.len(), 1);
        assert_eq!(rewrites[0].to_string(), r#"replace /services/0/dashboard {"enabled":true,"download_url":"https://dashboard.example/download.zip"}"#);

        for dashboard in [Value::Null, json!(true), json!("panel"), json!({}), json!({"enabled": true, "download_url": DASHBOARD_URL})] {
            let service = json!({"type": "api", "dashboard": dashboard}).to_string();
            assert!(api_changes(&service, &overrides).is_empty(), "{service}");
        }
        overrides.api.web_dashboard = Some(false);
        assert!(rewrite_with(profile, &overrides).1.is_empty());
        for (dashboard, record) in [
            (json!({"enabled": true}), "replace /services/0/dashboard/enabled false"),
            (json!(true), r#"replace /services/0/dashboard {"enabled":false}"#),
        ] {
            assert_eq!(api_changes(&json!({"type": "api", "dashboard": dashboard}).to_string(), &overrides), [record]);
        }
    }

    fn api_changes(service: &str, overrides: &Overrides) -> Vec<String> {
        let (_, rewrites) = rewrite_with(&format!(r#"{{"services": [{service}]}}"#), overrides);
        rewrites.iter().map(ToString::to_string).collect()
    }

    fn all_set() -> Overrides {
        let mut overrides = overrides();
        overrides.api.allow_origin = vec!["https://a.example".into()];
        overrides.api.allow_private_network = Some(true);
        overrides
    }

    #[test]
    fn values_written_as_the_settings_set_them_are_no_change() {
        let same = r#"{"type": "api", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret",
                       "access_control_allow_origin": "https://a.example", "access_control_allow_private_network": true}"#;
        assert!(api_changes(same, &all_set()).is_empty());
        let unset = r#"{"type": "api", "access_control_allow_origin": [], "access_control_allow_private_network": false}"#;
        assert!(api_changes(unset, &overrides()).is_empty());
        assert!(api_changes(r#"{"type": "api"}"#, &all_set()).is_empty());
    }

    #[test]
    fn values_the_settings_replace_are_recorded() {
        let other = r#"{"type": "api", "listen": "::", "listen_port": 1, "secret": "mine",
                        "access_control_allow_origin": ["*"], "access_control_allow_private_network": false}"#;
        assert_eq!(
            api_changes(other, &all_set()),
            [
                r#"replace /services/0/listen "127.0.0.1""#,
                "replace /services/0/listen_port 9090",
                "replace /services/0/secret",
                r#"replace /services/0/access_control_allow_origin ["https://a.example"]"#,
                "replace /services/0/access_control_allow_private_network true",
            ]
        );
    }

    #[test]
    fn access_settings_that_are_not_added_leave_the_profiles_own() {
        let set = r#"{"services": [{"type": "api", "access_control_allow_origin": "*", "access_control_allow_private_network": true}]}"#;
        let (out, rewrites) = rewrite_with(set, &overrides());
        assert_eq!((&out["services"][0]["access_control_allow_origin"], &out["services"][0]["access_control_allow_private_network"]), (&json!("*"), &json!(true)));
        assert!(rewrites.is_empty());
        let mut overrides = overrides();
        overrides.api.allow_private_network = Some(false);
        assert_eq!(rewrite_with(set, &overrides).1, [Rewrite::replaced("/services/0/access_control_allow_private_network", false)]);
    }

    #[test]
    fn a_replaced_secret_is_recorded_without_either_secret() {
        let (_, rewrites) = rewrite(r#"{"services": [{"type": "api", "secret": "mine"}]}"#);
        assert_eq!(rewrites, [Rewrite { pointer: "/services/0/secret".into(), change: Change::ReplacedSecret }]);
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
        overrides.api.allow_private_network = Some(true);
        let (out, _) = rewrite_with(r#"{"services": [{"type": "resolved", "tag": "monobox-api"}]}"#, &overrides);
        assert_eq!(out["inbounds"][0]["listen"], "0.0.0.0");
        assert_eq!(
            out["services"][1],
            json!({"type": "api", "tag": "monobox-api-2", "listen": "0.0.0.0", "listen_port": 9090, "secret": "s3cret",
                   "access_control_allow_origin": ["*"], "access_control_allow_private_network": true, "dashboard": {"enabled": true}})
        );
    }
}
