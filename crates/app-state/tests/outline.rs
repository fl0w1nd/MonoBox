use std::path::PathBuf;

use app_state::outline::{Entries, Location, Outline, Schema, Shown, Summary};

fn output() -> Option<String> {
    let binary = std::env::var_os("SING_BOX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box"));
    if !binary.exists() {
        eprintln!("skipped: no sing-box binary at {}", binary.display());
        return None;
    }
    let output = std::process::Command::new(binary).arg("schema").output().unwrap();
    assert!(output.status.success());
    Some(String::from_utf8(output.stdout).unwrap())
}

fn schema() -> Option<Schema> {
    Some(Schema::parse(&output()?).unwrap())
}

#[test]
fn the_document_is_the_whole_schema() {
    let Some(output) = output() else { return };
    let schema = Schema::parse(&output).unwrap();
    assert_eq!(serde_json::to_string_pretty(schema.document()).unwrap(), output.trim_end());
}

fn items<'a>(outline: &'a Outline, section: &str, list: &str) -> &'a [app_state::outline::Item] {
    match &outline.list(section, list).unwrap().entries {
        Entries::Items(items) => items,
        Entries::Rules(_) => panic!("{section}.{list} laid out as rules"),
    }
}

#[test]
fn a_provider_profile_by_the_schema() {
    let Some(schema) = schema() else { return };
    let outline = schema.outline(include_str!("fixtures/router-provider.json")).unwrap();

    let keys: Vec<&str> = outline.sections.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["log", "dns", "http_clients", "endpoints", "inbounds", "outbounds", "providers", "route", "services", "experimental"]);

    let providers = items(&outline, "providers", "providers");
    let home = &providers[0];
    assert_eq!((home.tag.as_deref(), home.kind.as_deref()), (Some("home-ssh"), Some("remote")));
    assert_eq!(home.required.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["url"]);
    let client = home.links.iter().find(|f| f.key == "http_client").unwrap().reference.clone().unwrap();
    assert_eq!((client.kind.as_str(), client.tags.as_slice()), ("http_client", ["http-direct".to_owned()].as_slice()));

    let outbounds = items(&outline, "outbounds", "outbounds");
    assert_eq!(outbounds.len(), 27);
    let manual = outbounds.iter().find(|o| o.tag.as_deref() == Some("手动切换")).unwrap();
    assert_eq!(manual.links.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["providers"]);

    let direct = outbounds.iter().find(|o| o.tag.as_deref() == Some("sunshine-direct")).unwrap();
    let resolver = direct.links.iter().find(|f| f.key == "domain_resolver.server").unwrap();
    assert_eq!(resolver.reference.as_ref().unwrap().kind, "dns_server");

    let Entries::Rules(rules) = &outline.list("route", "rules").unwrap().entries else { panic!("route.rules as items") };
    assert_eq!(rules.len(), 44);
    let first = &rules[0];
    assert_eq!((first.matches[0].key.as_str(), first.action.as_str()), ("inbound", "hijack-dns"));
    let third = &rules[2];
    assert_eq!(third.action, "route");
    assert_eq!(third.matches.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["inbound"]);
    assert_eq!(third.targets[0].reference.as_ref().unwrap().tags, ["mixed-proxy"]);
    let logical = rules.iter().find(|r| r.matches.iter().any(|f| f.key == "mode")).unwrap();
    assert!(logical.matches.iter().any(|f| f.key == "rules" && matches!(f.value, Shown::Objects(_))));

    assert!(matches!(outline.list("dns", "rules").unwrap().entries, Entries::Rules(_)));
    assert_eq!(items(&outline, "route", "rule_set").len(), 58);

    assert_eq!(outline.find("outbound", "ts-ep"), Some(Location { section: "endpoints".into(), list: "endpoints".into(), index: 0 }));
    assert_eq!(outline.find("dns_server", "alidns").map(|l| l.list), Some("servers".into()));
    assert_eq!(outline.find("outbound", "nowhere"), None);
}

#[test]
fn a_template_with_comments_and_empty_groups() {
    let Some(schema) = schema() else { return };
    let text = format!("// a comment\n{}", include_str!("fixtures/router-template.json"));
    let outline = schema.outline(&text).unwrap();
    assert!(outline.section("outbounds").is_some());
    assert!(schema.outline("{ not json").is_err());
}

#[test]
fn concrete_nodes_by_their_branches() {
    let Some(schema) = schema() else { return };
    let outline = schema.outline(include_str!("fixtures/router-nodes.json")).unwrap();
    let outbounds = items(&outline, "outbounds", "outbounds");
    assert_eq!(outbounds.len(), 60);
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
    let outline = schema.outline(include_str!("fixtures/router-provider.json")).unwrap();
    let len = |section: &str, list: &str| outline.list(section, list).unwrap().entries.len();
    let summary = outline.summary();
    assert_eq!(summary.outbounds, Some(len("outbounds", "outbounds") + len("endpoints", "endpoints")));
    assert_eq!(summary.providers, Some(len("providers", "providers")));
    assert_eq!(summary.inbounds, Some(len("inbounds", "inbounds")));
    assert_eq!(summary.route, Some(len("route", "rules")));
    assert_eq!(summary.dns, Some(len("dns", "rules")));
    assert_eq!(summary.other, 4);

    let outline = schema.outline(r#"{"log": {}, "outbounds": [{"type": "direct", "tag": "d"}], "route": {"final": "d"}}"#).unwrap();
    assert_eq!(
        outline.summary(),
        Summary { outbounds: Some(1), providers: None, inbounds: None, route: Some(0), dns: None, other: 1 }
    );
}
