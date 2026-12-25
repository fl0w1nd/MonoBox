use serde_json::json as value;

use super::changes::{call, refusal, writable};
use super::config::Gui;
use super::runtime::api;
use super::*;
use crate::profiles::{ProfileId, Profiles, Settings};

const NULLABLE: [&str; 18] = [
    "/overrides/api/allow_private_network",
    "/overrides/api/web_dashboard",
    "/overrides/api/web_dashboard_update_hours",
    "/overrides/tun/strict_route",
    "/overrides/tun/dns_mode",
    "/overrides/tun/mtu",
    "/overrides/tun/udp_timeout_seconds",
    "/overrides/tun/udp_mapping",
    "/overrides/tun/udp_filtering",
    "/overrides/tun/udp_nat_max",
    "/overrides/dns_cache/mode",
    "/overrides/dns_cache/capacity",
    "/overrides/cache_file/store_dns",
    "/overrides/cache_file/store_fakeip",
    "/overrides/cache_file/buffer_size_mib",
    "/overrides/cache_file/flush_interval_seconds",
    "/overrides/unified_delay",
    "/overrides/clash_api/allow_private_network",
];

const FIELDS: [&str; 46] = [
    "/auto_run",
    "/overrides/proxy_port",
    "/overrides/allow_lan",
    "/overrides/api/port",
    "/overrides/api/allow_lan",
    "/overrides/api/allow_origin",
    "/overrides/api/allow_private_network",
    "/overrides/api/web_dashboard",
    "/overrides/api/web_dashboard_url",
    "/overrides/api/web_dashboard_update_hours",
    "/overrides/api/web_dashboard_http_client",
    "/overrides/tun/address",
    "/overrides/tun/route_exclude_address",
    "/overrides/tun/exclude_apns",
    "/overrides/tun/strict_route",
    "/overrides/tun/dns_mode",
    "/overrides/tun/route_address",
    "/overrides/tun/route_address_set",
    "/overrides/tun/route_exclude_address_set",
    "/overrides/tun/mtu",
    "/overrides/tun/udp_timeout_seconds",
    "/overrides/tun/udp_mapping",
    "/overrides/tun/udp_filtering",
    "/overrides/tun/udp_nat_max",
    "/overrides/dns_cache/mode",
    "/overrides/dns_cache/optimistic_timeout_hours",
    "/overrides/dns_cache/capacity",
    "/overrides/cache_file/path",
    "/overrides/cache_file/store_dns",
    "/overrides/cache_file/store_fakeip",
    "/overrides/cache_file/buffer_size_mib",
    "/overrides/cache_file/flush_interval_seconds",
    "/overrides/unified_delay",
    "/overrides/clash_api/external_controller",
    "/overrides/clash_api/default_mode",
    "/overrides/clash_api/allow_origin",
    "/overrides/clash_api/allow_private_network",
    "/overrides/clash_api/external_ui",
    "/overrides/clash_api/external_ui_download_url",
    "/overrides/clash_api/external_ui_download_detour",
    "/overrides/dns_query_log/enabled",
    "/overrides/dns_query_log/memory_only",
    "/overrides/dns_query_log/memory_size",
    "/overrides/dns_query_log/retention_hours",
    "/overrides/dns_query_log/max_size_mib",
    "/overrides/dns_query_log/flush_interval_seconds",
];

fn edited() -> Value {
    value!({
        "auto_run": true,
        "overrides": {
            "proxy_port": 1080, "allow_lan": true,
            "api": {
                "port": 65535, "allow_lan": true, "allow_origin": ["https://a.example", "https://b.example"], "allow_private_network": true,
                "web_dashboard": false, "web_dashboard_url": "https://example.com/ui.zip",
                "web_dashboard_update_hours": 8760, "web_dashboard_http_client": "client",
            },
            "tun": {
                "address": ["10.0.0.1/30"], "route_exclude_address": ["192.168.0.0/16", "fd00::/8"], "exclude_apns": true, "strict_route": false,
                "dns_mode": "native", "route_address": ["0.0.0.0/1", "::/1"], "route_address_set": ["in", "in-2"], "route_exclude_address_set": ["out"],
                "mtu": 1280, "udp_timeout_seconds": 86400, "udp_mapping": "address_dependent", "udp_filtering": "address_and_port_dependent",
                "udp_nat_max": 1000000,
            },
            "dns_cache": { "mode": "never_expire", "optimistic_timeout_hours": 1, "capacity": 1024 },
            "cache_file": { "path": "own.db", "store_dns": false, "store_fakeip": true, "buffer_size_mib": 1024, "flush_interval_seconds": 86400 },
            "unified_delay": false,
            "clash_api": {
                "external_controller": "[::1]:9091", "default_mode": "Global", "allow_origin": ["*"], "allow_private_network": false,
                "external_ui": "ui", "external_ui_download_url": "http://example.com/ui.zip", "external_ui_download_detour": "direct",
            },
            "dns_query_log": {
                "enabled": false, "memory_only": false, "memory_size": 100000, "retention_hours": 8760, "max_size_mib": 1,
                "flush_interval_seconds": 1,
            },
        },
    })
}

fn only(field: &str, value: &Value) -> Value {
    field.split('/').skip(1).collect::<Vec<_>>().into_iter().rev().fold(value.clone(), |inner, key| value!({ key: inner }))
}

fn keep_credentials(gui: &mut Gui) -> Settings {
    let settings = &mut gui.settings;
    settings.selected_profile_id = Some(ProfileId::random());
    settings.system_proxy = true;
    settings.tun = true;
    settings.events_seen = 7;
    settings.overrides.api.secret = "api-secret".into();
    settings.overrides.clash_api.secret = "clash-secret".into();
    settings.agent.key = Key("agent-key".into());
    settings.github_token = serde_json::from_value(value!("github-token")).unwrap();
    settings.clone()
}

fn stored(gui: &Gui) -> Settings {
    Profiles::open(gui.dir.path()).unwrap().settings().unwrap()
}

async fn edit(port: u16, body: Value) -> (u16, Value) {
    call(Method::PATCH, port, "/settings", Some(body)).await
}

async fn accepted(port: u16, body: Value, changed: bool) {
    assert_eq!(edit(port, body.clone()).await, (200, value!({ "changed": changed, "restart_requested": false })), "{body}");
}

#[tokio::test]
async fn every_field_is_edited_on_its_own_and_stored() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    let untouched = keep_credentials(&mut gui.lock().unwrap());
    let mut expected = api(port, "/settings").await.1;
    for field in FIELDS {
        let new = edited().pointer(field).unwrap().clone();
        assert_ne!(expected.pointer(field), Some(&new), "{field}");
        accepted(port, only(field, &new), true).await;
        *expected.pointer_mut(field).unwrap() = new.clone();
        assert_eq!(api(port, "/settings").await.1, expected, "{field}");
        {
            let gui = gui.lock().unwrap();
            assert_eq!(stored(&gui), gui.settings, "{field}");
            std::fs::remove_file(gui.profiles.settings_path()).unwrap();
        }
        accepted(port, only(field, &new), false).await;
        assert!(!gui.lock().unwrap().profiles.settings_path().exists(), "{field}");
    }
    let gui = gui.lock().unwrap();
    let mut settings = gui.settings.clone();
    assert_eq!((settings.overrides.api.secret.as_str(), settings.overrides.clash_api.secret.as_str()), ("api-secret", "clash-secret"));
    settings.overrides = untouched.overrides.clone();
    settings.auto_run = untouched.auto_run;
    assert_eq!(settings, untouched);
}

#[tokio::test]
async fn all_fields_are_edited_in_one_request() {
    let (_fixture, port) = writable().await;
    accepted(port, edited(), true).await;
    let listed = api(port, "/settings").await.1;
    assert_eq!((&listed["auto_run"], &listed["overrides"]), (&edited()["auto_run"], &edited()["overrides"]));
    accepted(port, edited(), false).await;
}

#[tokio::test]
async fn one_invalid_field_refuses_the_whole_edit() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    keep_credentials(&mut gui.lock().unwrap());
    accepted(port, value!({ "auto_run": true }), true).await;
    let before = gui.lock().unwrap().state();

    let mut refused = vec![value!({}), value!(null), value!([]), value!([true]), value!("x"), value!({ "overrides": {} }), value!({ "auto_run": false, "overrides": {} })];
    for nested in ["api", "tun", "dns_cache", "cache_file", "clash_api", "dns_query_log"] {
        refused.push(value!({ "overrides": { nested: {} } }));
        refused.push(value!({ "auto_run": false, "overrides": { "proxy_port": 1080, nested: {} } }));
    }
    let mut invalid: Vec<(&str, Value)> = vec![("/overrides", value!([])), ("/overrides/api", value!([1])), ("/overrides/tun", value!("x")), ("/overrides/dns_query_log", value!(true))];
    invalid.extend(["/overrides", "/overrides/api", "/overrides/tun", "/overrides/dns_cache", "/overrides/cache_file", "/overrides/clash_api", "/overrides/dns_query_log"].map(|field| (field, Value::Null)));
    invalid.extend(FIELDS.into_iter().filter(|field| !NULLABLE.contains(field)).map(|field| (field, Value::Null)));
    invalid.extend(FIELDS.map(|field| (field, value!({ "x": 1 }))));
    invalid.extend(
        [
            "/system_proxy", "/tun", "/agent", "/agent/key", "/github_token", "/selected_profile_id", "/unknown", "/overrides/unknown", "/overrides/secret",
            "/overrides/api/secret", "/overrides/api/unknown", "/overrides/tun/unknown", "/overrides/dns_query_log/path", "/overrides/cache_file/enabled", "/overrides/clash_api/secret",
        ]
        .map(|field| (field, value!(true))),
    );
    for field in ["/auto_run", "/overrides/allow_lan", "/overrides/api/allow_lan", "/overrides/api/web_dashboard", "/overrides/tun/exclude_apns", "/overrides/tun/strict_route", "/overrides/unified_delay", "/overrides/cache_file/store_dns", "/overrides/dns_query_log/enabled", "/overrides/dns_query_log/memory_only"] {
        invalid.extend([value!("true"), value!(1)].map(|value| (field, value)));
    }
    for field in ["/overrides/proxy_port", "/overrides/api/port"] {
        invalid.extend([value!(0), value!(-1), value!(65536), value!(80.5), value!("7891")].map(|value| (field, value)));
    }
    for (field, above) in [
        ("/overrides/dns_query_log/memory_size", 100_001_u64),
        ("/overrides/dns_query_log/retention_hours", 8761),
        ("/overrides/dns_query_log/max_size_mib", 1 << 32),
        ("/overrides/dns_query_log/flush_interval_seconds", 1 << 32),
        ("/overrides/api/web_dashboard_update_hours", 8761),
        ("/overrides/tun/mtu", 65536),
        ("/overrides/tun/udp_timeout_seconds", 86401),
        ("/overrides/tun/udp_nat_max", 1_000_001),
        ("/overrides/dns_cache/optimistic_timeout_hours", 8761),
        ("/overrides/dns_cache/capacity", 1_000_001),
        ("/overrides/cache_file/buffer_size_mib", 1025),
        ("/overrides/cache_file/flush_interval_seconds", 86401),
    ] {
        invalid.extend([value!(0), value!(-1), value!(above), value!(1.5), value!("24h")].map(|value| (field, value)));
    }
    for origins in [value!("*"), value!([""]), value!(["  "]), value!(["https://a.example", ""]), value!(["https://a.example,https://b.example"]), value!([1])] {
        invalid.push(("/overrides/api/allow_origin", origins));
    }
    for url in ["example.com/ui.zip", "ftp://example.com/ui.zip", "https://", "https:///ui.zip"] {
        invalid.push(("/overrides/api/web_dashboard_url", value!(url)));
    }
    for address in [
        value!([]), value!([""]), value!(["10.0.0.1"]), value!(["10.0.0.1/33"]), value!(["fd00::1/129"]), value!(["x/8"]), value!("10.0.0.1/30"),
        value!(["10.0.0.1/30", "10.0.1.1/30"]), value!(["fd00::1/126", "fd01::1/126"]), value!(["10.0.0.1/30", "fd00::1/126", ""]),
    ] {
        invalid.push(("/overrides/tun/address", address));
    }
    for address in ["127.0.0.1", ":0", "localhost:x"] {
        invalid.push(("/overrides/clash_api/external_controller", value!(address)));
    }
    for prefixes in [value!([""]), value!(["10.0.0.0"]), value!(["10.0.0.0/8", "10.0.0.0/33"]), value!("10.0.0.0/8"), value!([null])] {
        invalid.push(("/overrides/tun/route_exclude_address", prefixes));
    }
    for mode in [
        value!(""), value!("Native"), value!("unset"), value!(false), value!(["native"]), value!({ "disabled": null }), value!({ "native": null }), value!({ "hijack": null }),
    ] {
        for field in ["/overrides/tun/dns_mode", "/overrides/tun/udp_mapping", "/overrides/tun/udp_filtering", "/overrides/dns_cache/mode"] {
            invalid.push((field, mode.clone()));
        }
    }
    for (field, value) in invalid {
        let alone = only(field, &value);
        let mut mixed = value!({ "auto_run": false, "overrides": { "proxy_port": 1080, "api": { "web_dashboard": true }, "tun": { "exclude_apns": true } } });
        let (parent, key) = field.rsplit_once('/').unwrap();
        if let Some(parent) = mixed.pointer_mut(parent).and_then(Value::as_object_mut) {
            parent.insert(key.into(), value);
            refused.push(mixed);
        }
        refused.push(alone);
    }
    for body in refused {
        let (status, answer) = edit(port, body.clone()).await;
        assert_eq!((status, &answer["error"]["code"]), (400, &value!("invalid_request")), "{body} {answer}");
    }
    assert_eq!(gui.lock().unwrap().state(), before);

    let named = edit(port, value!({ "overrides": { "tun": { "route_exclude_address": ["10.0.0.0/33"] } } })).await.1;
    let message = named["error"]["message"].as_str().unwrap();
    assert!(message.contains("overrides.tun.route_exclude_address") && message.contains("10.0.0.0/33"), "{message}");
}

#[tokio::test]
async fn a_default_port_equals_an_unset_one() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    let defaults = value!({ "overrides": { "proxy_port": 7890, "api": { "port": 9090 } } });
    accepted(port, defaults.clone(), false).await;
    accepted(port, value!({ "auto_run": true, "overrides": { "proxy_port": 7890 } }), true).await;
    let ports = || {
        let gui = gui.lock().unwrap();
        (gui.settings.overrides.proxy_port, gui.settings.overrides.api.port)
    };
    assert_eq!(ports(), (0, 0));
    accepted(port, value!({ "overrides": { "proxy_port": 9090, "api": { "port": 7890 } } }), true).await;
    assert_eq!(ports(), (9090, 7890));
    accepted(port, defaults.clone(), true).await;
    assert_eq!(ports(), (7890, 9090));
    accepted(port, defaults, false).await;
}

#[tokio::test]
async fn lists_are_replaced_whole() {
    let (_fixture, port) = writable().await;
    let edited = async |field: &str, new: Value, changed, expected: Value| {
        accepted(port, only(field, &new), changed).await;
        assert_eq!(api(port, "/settings").await.1.pointer(field), Some(&expected), "{field} {new}");
    };
    let address = "/overrides/tun/address";
    edited(address, value!(["fd00::1/126"]), true, value!(["fd00::1/126"])).await;
    edited(address, value!(["10.0.0.1/30"]), true, value!(["10.0.0.1/30"])).await;
    edited(address, value!([" fd00::1/126 ", "10.0.0.1/30"]), true, value!(["10.0.0.1/30", "fd00::1/126"])).await;
    edited(address, value!(["10.0.0.1/30", "fd00::1/126"]), false, value!(["10.0.0.1/30", "fd00::1/126"])).await;
    for (field, one, two) in [("/overrides/api/allow_origin", " https://a.example ", "*"), ("/overrides/tun/route_exclude_address", " 10.0.0.0/8 ", "fd00::/8")] {
        edited(field, value!([one, two]), true, value!([one.trim(), two])).await;
        edited(field, value!([two]), true, value!([two])).await;
        edited(field, value!([]), true, value!([])).await;
        edited(field, value!([]), false, value!([])).await;
    }
    let url = "/overrides/api/web_dashboard_url";
    edited(url, value!(" https://example.com/ui.zip "), true, value!("https://example.com/ui.zip")).await;
    edited(url, value!(""), true, value!("")).await;
}

#[tokio::test]
async fn null_removes_an_override_and_an_absent_field_keeps_it() {
    let (_fixture, port) = writable().await;
    accepted(port, edited(), true).await;
    let mut expected = api(port, "/settings").await.1;
    for field in NULLABLE {
        accepted(port, only(field, &Value::Null), true).await;
        *expected.pointer_mut(field).unwrap() = Value::Null;
        assert_eq!(api(port, "/settings").await.1, expected, "{field}");
        accepted(port, only(field, &Value::Null), false).await;
    }
}

#[tokio::test]
async fn a_refused_edit_names_why() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    let before = gui.lock().unwrap().state();
    for (kind, status, code) in [
        (ErrorKind::CoreRunning, 409, "conflict"),
        (ErrorKind::Restoring, 409, "conflict"),
        (ErrorKind::DiskFull, 500, "internal"),
        (ErrorKind::MalformedSettings, 500, "internal"),
    ] {
        gui.lock().unwrap().failure = Some(kind.into());
        refusal(status, code, edit(port, edited()).await);
    }
    assert_eq!(gui.lock().unwrap().state(), before);
}
