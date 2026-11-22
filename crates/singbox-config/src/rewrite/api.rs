//! The GUI's API settings over the profile's first `api` service (its other keys, such as
//! `dashboard`, stay; `tls` goes, the GUI talks plain HTTP/2), or a new `api` service with them.
//! Other `api` services stay as they are.

use serde_json::{Map, Value};

use super::{Context, Report, Rewrite, free_tag, listen};
use crate::{ApiOverrides, Config, Service};

/// Tag of the `api` service added to a profile without one; suffixed when the profile uses it.
const API_SERVICE_TAG: &str = "gpui-box-api";

/// Keys of an `api` service the GUI owns, whether or not it sets them.
const OWNED_KEYS: [&str; 5] = ["listen", "listen_port", "secret", "access_control_allow_origin", "access_control_allow_private_network"];

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let keys = keys(&ctx.overrides.api);
    match config.services.iter_mut().enumerate().find(|(_, service)| service.kind == "api") {
        Some((index, service)) => {
            for key in OWNED_KEYS {
                service.rest.remove(key);
            }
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
        assert_eq!(rewrites, [Rewrite::RemovedApiTls { service: 1 }]);
        assert_eq!(rewrites[0].to_string(), "remove /services/1/tls");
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
