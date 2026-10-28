//! With the tun inbound on, `route.auto_detect_interface` is forced on unless the profile names a
//! non-empty `default_interface`: otherwise the core's own outbound connections would go back into
//! the tun. The core takes an empty one as unset.

use super::{Context, Report, Rewrite};
use crate::{Config, Route};

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    if !ctx.overrides.tun.enabled {
        return;
    }
    let route = config.route.get_or_insert_with(Route::default);
    if route.default_interface.as_deref().is_some_and(|name| !name.is_empty()) {
        return;
    }
    if route.auto_detect_interface.replace(true) == Some(false) {
        report.rewrites.push(Rewrite::EnabledAutoDetectInterface);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{overrides, rewrite, rewrite_with};
    use super::*;

    fn on() -> crate::Overrides {
        let mut overrides = overrides();
        overrides.tun.enabled = true;
        overrides
    }

    #[test]
    fn tun_on_detects_the_default_interface() {
        let (out, rewrites) = rewrite_with(r#"{"route": {"final": "proxy", "auto_detect_interface": false}}"#, &on());
        assert_eq!(out["route"], json!({"final": "proxy", "auto_detect_interface": true}));
        assert_eq!(rewrites, [Rewrite::EnabledAutoDetectInterface]);
        assert_eq!(rewrites[0].to_string(), "replace /route/auto_detect_interface true");

        let (out, rewrites) = rewrite_with("{}", &on());
        assert_eq!(out["route"], json!({"auto_detect_interface": true}));
        assert!(rewrites.is_empty());
    }

    #[test]
    fn a_named_default_interface_stays() {
        let profile = r#"{"route": {"default_interface": "en0", "auto_detect_interface": false}}"#;
        let (out, rewrites) = rewrite_with(profile, &on());
        assert_eq!(out["route"], json!({"default_interface": "en0", "auto_detect_interface": false}));
        assert!(rewrites.is_empty());
    }

    #[test]
    fn an_empty_default_interface_is_unset() {
        let (out, rewrites) = rewrite_with(r#"{"route": {"default_interface": "", "auto_detect_interface": false}}"#, &on());
        assert_eq!(out["route"], json!({"default_interface": "", "auto_detect_interface": true}));
        assert_eq!(rewrites, [Rewrite::EnabledAutoDetectInterface]);
    }

    #[test]
    fn tun_off_leaves_route_alone() {
        let (out, rewrites) = rewrite(r#"{"route": {"auto_detect_interface": false}}"#);
        assert_eq!(out["route"], json!({"auto_detect_interface": false}));
        assert!(rewrites.is_empty());
    }
}
