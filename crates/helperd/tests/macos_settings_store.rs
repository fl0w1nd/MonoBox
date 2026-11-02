//! The SCPreferences store against this Mac's real settings.
//!
//! Reading runs as any user. The write round trip needs root and is ignored by default:
//! `cargo test -p helperd --test macos_settings_store --no-run`, then
//! `sudo <test binary> --ignored --test-threads 1`. It sets an HTTP proxy on the first service and
//! puts the exact original dictionary back.
#![cfg(target_os = "macos")]

use std::process::Command;

use helperd::macos::settings_store::ScPreferencesStore;
use lifecycle::service_settings::SettingsStore;
use serde_json::{Value, json};

fn networksetup(args: &[&str]) -> String {
    let output = Command::new("networksetup").args(args).output().unwrap();
    String::from_utf8(output.stdout).unwrap()
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[test]
#[ignore = "reads this Mac's network services"]
fn lists_enabled_hardware_services_and_reads_their_proxies() {
    let store = ScPreferencesStore;
    let services = store.services().unwrap();
    assert!(!services.is_empty());
    let enabled: Vec<String> = networksetup(&["-listallnetworkservices"])
        .lines()
        .skip(1)
        .filter(|l| !l.starts_with('*'))
        .map(str::to_owned)
        .collect();
    for service in &services {
        assert!(enabled.contains(&service.name), "{} is not an enabled service: {enabled:?}", service.name);
        // Same answer as networksetup for the HTTP proxy switch.
        let proxies = store.read("Proxies", &service.id).unwrap().expect("service exists");
        let on = proxies.get("HTTPEnable") == Some(&json!(1));
        let web = networksetup(&["-getwebproxy", &service.name]);
        assert!(web.contains(if on { "Enabled: Yes" } else { "Enabled: No" }), "{}: {web}", service.name);
    }
    // networksetup lists in service order too.
    let names: Vec<&String> = services.iter().map(|s| &s.name).collect();
    let in_order: Vec<&String> = enabled.iter().filter(|n| names.contains(n)).collect();
    assert_eq!(names, in_order);
    assert_eq!(store.read("Proxies", "00000000-0000-0000-0000-000000000000").unwrap(), None);
}

#[test]
fn writing_without_root_is_refused() {
    if is_root() {
        return;
    }
    let error = ScPreferencesStore.write("Proxies", &[]).unwrap_err().to_string();
    assert!(error.contains("SCPreferencesLock"), "{error}");
}

#[test]
#[ignore = "needs root, changes the system proxy for a moment"]
fn write_round_trip_restores_the_exact_dictionary() {
    assert!(is_root(), "run as root");
    let mut store = ScPreferencesStore;
    let service = store.services().unwrap().remove(0);
    let original = store.read("Proxies", &service.id).unwrap().unwrap();

    let mut changed = original.clone();
    changed.insert("HTTPEnable".into(), json!(1));
    changed.insert("HTTPProxy".into(), json!("127.0.0.1"));
    changed.insert("HTTPPort".into(), json!(65531));
    store.write("Proxies", &[(service.id.clone(), changed.clone())]).unwrap();
    assert_eq!(store.read("Proxies", &service.id).unwrap().unwrap(), changed);
    let web = networksetup(&["-getwebproxy", &service.name]);
    assert!(web.contains("Enabled: Yes") && web.contains("65531"), "{web}");

    store.write("Proxies", &[(service.id.clone(), original.clone())]).unwrap();
    assert_eq!(Value::Object(store.read("Proxies", &service.id).unwrap().unwrap()), Value::Object(original));
}

#[test]
#[ignore = "needs root, changes the system DNS for a moment"]
fn dns_round_trip_restores_the_exact_dictionary() {
    assert!(is_root(), "run as root");
    let mut store = ScPreferencesStore;
    let service = store.services().unwrap().remove(0);
    let original = store.read("DNS", &service.id).unwrap().unwrap();

    let mut changed = original.clone();
    changed.insert("ServerAddresses".into(), json!(["198.18.0.53"]));
    store.write("DNS", &[(service.id.clone(), changed.clone())]).unwrap();
    assert_eq!(store.read("DNS", &service.id).unwrap().unwrap(), changed);
    let servers = networksetup(&["-getdnsservers", &service.name]);
    assert!(servers.contains("198.18.0.53"), "{servers}");

    store.write("DNS", &[(service.id.clone(), original.clone())]).unwrap();
    assert_eq!(Value::Object(store.read("DNS", &service.id).unwrap().unwrap()), Value::Object(original));
}
