//! Inbounds: every `tun` inbound goes; `set_system_proxy` is forced off, since helperd owns the
//! system proxy and its journal; the inbound the system proxy points at is added (a mixed inbound
//! on the bound proxy port).

use serde_json::Map;

use super::{Context, Report, Rewrite, free_tag, listen};
use crate::{Config, Inbound, Overrides};

/// Tag of the inbound added for the system proxy; suffixed when the profile uses it.
pub const SYSTEM_PROXY_TAG: &str = "system-proxy";

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    for (index, inbound) in config.inbounds.iter_mut().enumerate() {
        if inbound.kind == "tun" {
            report.rewrites.push(Rewrite::RemovedTun { inbound: index });
        } else if inbound.set_system_proxy.take() == Some(true) {
            report.rewrites.push(Rewrite::DisabledSetSystemProxy { inbound: index });
        }
    }
    config.inbounds.retain(|inbound| inbound.kind != "tun");
    let inbound = system_proxy_inbound(&config.inbounds, ctx.overrides);
    config.inbounds.push(inbound);
}

fn system_proxy_inbound(inbounds: &[Inbound], overrides: &Overrides) -> Inbound {
    let tag = free_tag(SYSTEM_PROXY_TAG, |tag| inbounds.iter().any(|inbound| inbound.tag.as_deref() == Some(tag)));
    let mut rest = Map::new();
    rest.insert("listen".into(), listen(overrides.proxy_lan).into());
    rest.insert("listen_port".into(), overrides.proxy_port.into());
    Inbound { kind: "mixed".into(), tag: Some(tag), set_system_proxy: None, rest }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::rewrite;
    use super::*;

    #[test]
    fn turns_off_set_system_proxy_and_leaves_the_rest_of_the_inbound() {
        let (out, rewrites) = rewrite(
            r#"{"inbounds": [
                {"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 2080, "set_system_proxy": true},
                {"type": "http", "set_system_proxy": false}
            ]}"#,
        );
        assert_eq!(
            out["inbounds"],
            json!([
                {"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 2080},
                {"type": "http"},
                {"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}
            ])
        );
        assert_eq!(rewrites, [Rewrite::DisabledSetSystemProxy { inbound: 0 }]);
        assert_eq!(rewrites[0].to_string(), "remove /inbounds/0/set_system_proxy");
    }

    #[test]
    fn drops_every_tun_inbound_while_tun_is_off() {
        let (out, rewrites) = rewrite(
            r#"{"inbounds": [
                {"type": "tun", "tag": "tun-in", "address": ["172.19.0.1/30"], "auto_route": true},
                {"type": "mixed", "tag": "mixed-in", "listen_port": 2080},
                {"type": "tun", "address": ["172.20.0.1/30"]}
            ],
            "route": {"rules": [{"inbound": ["tun-in"], "action": "hijack-dns"}]}}"#,
        );
        assert_eq!(
            out["inbounds"],
            json!([
                {"type": "mixed", "tag": "mixed-in", "listen_port": 2080},
                {"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}
            ])
        );
        assert_eq!(out["route"], json!({"rules": [{"inbound": ["tun-in"], "action": "hijack-dns"}]}));
        assert_eq!(rewrites, [Rewrite::RemovedTun { inbound: 0 }, Rewrite::RemovedTun { inbound: 2 }]);
        assert_eq!(rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(), ["remove /inbounds/0", "remove /inbounds/2"]);
    }

    #[test]
    fn system_proxy_inbound_tag_steps_around_the_profiles_own() {
        let (out, _) = rewrite(r#"{"inbounds": [{"type": "http", "tag": "system-proxy"}, {"type": "socks", "tag": "system-proxy-2"}]}"#);
        assert_eq!(out["inbounds"][2]["tag"], "system-proxy-3");
    }
}
