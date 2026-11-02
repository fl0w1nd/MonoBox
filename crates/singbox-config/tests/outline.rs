//! Outlines of real profiles by the bundled core's schema.

use std::path::PathBuf;

use singbox_config::outline::{Entries, Location, Outline, Schema, Shown, Summary};

fn schema() -> Option<Schema> {
    let binary = std::env::var_os("SING_BOX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box"));
    if !binary.exists() {
        eprintln!("skipped: no sing-box binary at {}", binary.display());
        return None;
    }
    let output = std::process::Command::new(binary).arg("schema").output().unwrap();
    assert!(output.status.success());
    Some(Schema::parse(&String::from_utf8(output.stdout).unwrap()).unwrap())
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
}

fn items<'a>(outline: &'a Outline, section: &str, list: &str) -> &'a [singbox_config::outline::Item] {
    match &outline.list(section, list).unwrap().entries {
        Entries::Items(items) => items,
        Entries::Rules(_) => panic!("{section}.{list} laid out as rules"),
    }
}

#[test]
fn a_provider_profile_by_the_schema() {
    let Some(schema) = schema() else { return };
    let outline = schema.outline(&fixture("router-provider.json")).unwrap();

    // The schema's order, only what the profile has.
    let keys: Vec<&str> = outline.sections.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["log", "dns", "http_clients", "endpoints", "inbounds", "outbounds", "providers", "route", "services", "experimental"]);

    // A provider: its branch requires url and http_client; http_client names an item.
    let providers = items(&outline, "providers", "providers");
    let home = &providers[0];
    assert_eq!((home.tag.as_deref(), home.kind.as_deref()), (Some("home-ssh"), Some("remote")));
    assert_eq!(home.required.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["url"]);
    let client = home.links.iter().find(|f| f.key == "http_client").unwrap().reference.clone().unwrap();
    assert_eq!((client.kind.as_str(), client.tags.as_slice()), ("http_client", ["http-direct".to_owned()].as_slice()));

    // A selector's members are references; an empty member list links nothing.
    let outbounds = items(&outline, "outbounds", "outbounds");
    assert_eq!(outbounds.len(), 27);
    let manual = outbounds.iter().find(|o| o.tag.as_deref() == Some("手动切换")).unwrap();
    assert_eq!(manual.links.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["providers"]);

    // Nested objects flatten into dotted keys.
    let direct = outbounds.iter().find(|o| o.tag.as_deref() == Some("sunshine-direct")).unwrap();
    let resolver = direct.links.iter().find(|f| f.key == "domain_resolver.server").unwrap();
    assert_eq!(resolver.reference.as_ref().unwrap().kind, "dns_server");

    // Route rules split into what matches and what is done, by the schema's allOf.
    let Entries::Rules(rules) = &outline.list("route", "rules").unwrap().entries else { panic!("route.rules as items") };
    assert_eq!(rules.len(), 44);
    let first = &rules[0];
    assert_eq!((first.matches[0].key.as_str(), first.action.as_str()), ("inbound", "hijack-dns"));
    // No action set: the schema's default branch.
    let third = &rules[2];
    assert_eq!(third.action, "route");
    assert_eq!(third.matches.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["inbound"]);
    assert_eq!(third.targets[0].reference.as_ref().unwrap().tags, ["mixed-proxy"]);
    let logical = rules.iter().find(|r| r.matches.iter().any(|f| f.key == "mode")).unwrap();
    assert!(logical.matches.iter().any(|f| f.key == "rules" && matches!(f.value, Shown::Objects(_))));

    // DNS rules too; rule sets are plain items.
    assert!(matches!(outline.list("dns", "rules").unwrap().entries, Entries::Rules(_)));
    assert_eq!(items(&outline, "route", "rule_set").len(), 58);

    // References resolve to where the item is listed.
    assert_eq!(outline.find("outbound", "ts-ep"), Some(Location { section: "endpoints".into(), list: "endpoints".into(), index: 0 }));
    assert_eq!(outline.find("dns_server", "alidns").map(|l| l.list), Some("servers".into()));
    assert_eq!(outline.find("outbound", "nowhere"), None);
}

#[test]
fn a_template_with_comments_and_empty_groups() {
    let Some(schema) = schema() else { return };
    let text = format!("// a comment\n{}", fixture("router-template.json"));
    let outline = schema.outline(&text).unwrap();
    assert!(outline.section("outbounds").is_some());
    assert!(schema.outline("{ not json").is_err());
}

#[test]
fn concrete_nodes_by_their_branches() {
    let Some(schema) = schema() else { return };
    let outline = schema.outline(&fixture("router-nodes.json")).unwrap();
    let outbounds = items(&outline, "outbounds", "outbounds");
    assert_eq!(outbounds.len(), 60);
    // Every node's references point at something that exists.
    for item in outbounds {
        for link in &item.links {
            for tag in &link.reference.as_ref().unwrap().tags {
                assert!(outline.find(&link.reference.as_ref().unwrap().kind, tag).is_some(), "{:?} → {tag}", item.tag);
            }
        }
    }
    let reality = outbounds.iter().find(|i| i.tag.as_deref() == Some("日本 04 Reality")).unwrap();
    assert_eq!(reality.kind.as_deref(), Some("vless"));
    assert!(reality.fields.iter().any(|f| f.key == "tls.reality.public_key"));
}

#[test]
fn summary_counts_by_section() {
    let Some(schema) = schema() else { return };
    let outline = schema.outline(&fixture("router-provider.json")).unwrap();
    let len = |section: &str, list: &str| outline.list(section, list).unwrap().entries.len();
    let summary = outline.summary();
    assert_eq!(summary.outbounds, Some(len("outbounds", "outbounds") + len("endpoints", "endpoints")));
    assert_eq!(summary.providers, Some(len("providers", "providers")));
    assert_eq!(summary.inbounds, Some(len("inbounds", "inbounds")));
    assert_eq!(summary.route, Some(len("route", "rules")));
    assert_eq!(summary.dns, Some(len("dns", "rules")));
    // log, http_clients, services, experimental.
    assert_eq!(summary.other, 4);

    // A section without rules counts none; a missing one is not there.
    let outline = schema.outline(r#"{"log": {}, "outbounds": [{"type": "direct", "tag": "d"}], "route": {"final": "d"}}"#).unwrap();
    assert_eq!(
        outline.summary(),
        Summary { outbounds: Some(1), providers: None, inbounds: None, route: Some(0), dns: None, other: 1 }
    );
}
