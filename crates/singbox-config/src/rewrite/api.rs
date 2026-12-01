//! The GUI's API settings over the profile's first `api` service (its other keys, such as
//! `dashboard`, stay; `tls` goes, the GUI talks plain HTTP/2), or a new `api` service with them.
//! Other `api` services stay as they are.

use serde_json::{Map, Value};

use super::{ApiChange, Context, Report, Rewrite, free_tag, list, listen};
use crate::{ApiOverrides, Config, Service};

/// Tag of the `api` service added to a profile without one; suffixed when the profile uses it.
const API_SERVICE_TAG: &str = "gpui-box-api";

/// Keys of an `api` service the GUI owns, whether or not it sets them.
const OWNED_KEYS: [&str; 5] = ["listen", "listen_port", "secret", "access_control_allow_origin", "access_control_allow_private_network"];

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let keys = keys(&ctx.overrides.api);
    match config.services.iter_mut().enumerate().find(|(_, service)| service.kind == "api") {
        Some((index, service)) => {
            let profile: Map<String, Value> = OWNED_KEYS.iter().filter_map(|&key| Some((key.to_owned(), service.rest.remove(key)?))).collect();
            let changes = changes(&profile, &ctx.overrides.api);
            report.rewrites.extend(changes.into_iter().map(|change| Rewrite::ApiField { service: index, change }));
            if service.rest.remove("tls").is_some() {
                report.rewrites.push(Rewrite::RemovedApiTls { service: index });
            }
            service.rest.extend(keys);
        }
        None => {
            let tag = free_tag(API_SERVICE_TAG, |tag| config.services.iter().any(|s| s.tag.as_deref() == Some(tag)));
            config.services.push(Service { kind: "api".into(), tag: Some(tag), rest: keys });
        }
    }
}

/// What the settings change of the values the profile wrote for the owned keys (`profile`): a
/// value the profile did not write, or wrote as the settings do, is no change.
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

/// The keys the settings set; every one of them, so the profile's own go.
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

    use super::super::testing::{overrides, rewrite, rewrite_with};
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

    /// The changes to the first `api` service of `service`, with `overrides`.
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
        // Unset access settings, and `false` for the private network, are what the profile wrote.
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
        let (out, _) = rewrite_with(r#"{"services": [{"type": "resolved", "tag": "gpui-box-api"}]}"#, &overrides);
        assert_eq!(out["inbounds"][0]["listen"], "0.0.0.0");
        assert_eq!(
            out["services"][1],
            json!({"type": "api", "tag": "gpui-box-api-2", "listen": "0.0.0.0", "listen_port": 9090, "secret": "s3cret",
                   "access_control_allow_origin": ["*"], "access_control_allow_private_network": true})
        );
    }
}
