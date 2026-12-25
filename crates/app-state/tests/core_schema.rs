use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::{Value, json};

const OWNED: [(&str, &[(&str, &str)]); 1] = [(
    "experimental.dns_query_log",
    &[
        ("enabled", "boolean"),
        ("path", "string"),
        ("memory_only", "boolean"),
        ("retention", "string"),
        ("max_size", "integer|string"),
        ("memory_size", "integer"),
        ("flush_interval", "string"),
    ],
)];

const USED: [(&str, &str); 62] = [
    ("log.output", "string"),
    ("log.timestamp", "boolean"),
    ("route.default_interface", "string"),
    ("route.auto_detect_interface", "boolean"),
    ("dns.disable_cache", "boolean"),
    ("dns.disable_expire", "boolean"),
    ("dns.cache_capacity", "integer"),
    ("dns.optimistic", "boolean|object"),
    ("dns.optimistic.enabled", "boolean"),
    ("dns.optimistic.timeout", "string"),
    ("experimental.cache_file.enabled", "boolean"),
    ("experimental.cache_file.path", "string"),
    ("experimental.cache_file.store_dns", "boolean"),
    ("experimental.cache_file.store_fakeip", "boolean"),
    ("experimental.cache_file.buffer_size", "integer|string"),
    ("experimental.cache_file.flush_interval", "string"),
    ("experimental.unified_delay.enabled", "boolean"),
    ("experimental.clash_api.external_controller", "string"),
    ("experimental.clash_api.secret", "string"),
    ("experimental.clash_api.default_mode", "string"),
    ("experimental.clash_api.access_control_allow_origin", "[string]|string"),
    ("experimental.clash_api.access_control_allow_private_network", "boolean"),
    ("experimental.clash_api.external_ui", "string"),
    ("experimental.clash_api.external_ui_download_url", "string"),
    ("experimental.clash_api.external_ui_download_detour", "string"),
    ("experimental.v2ray_api.listen", "string"),
    ("inbounds:mixed.tag", "string"),
    ("inbounds:mixed.listen", "string"),
    ("inbounds:mixed.listen_port", "integer"),
    ("inbounds:mixed.set_system_proxy", "boolean"),
    ("inbounds:http.set_system_proxy", "boolean"),
    ("inbounds:tun.tag", "string"),
    ("inbounds:tun.auto_route", "boolean"),
    ("inbounds:tun.interface_name", "string"),
    ("inbounds:tun.dns_address", "[string]|string"),
    ("inbounds:tun.address", "[string]|string"),
    ("inbounds:tun.route_exclude_address", "[string]|string"),
    ("inbounds:tun.dns_mode", r#""disabled"|"hijack"|"native""#),
    ("inbounds:tun.strict_route", "boolean"),
    ("inbounds:tun.route_address", "[string]|string"),
    ("inbounds:tun.route_address_set", "[string]|string"),
    ("inbounds:tun.route_exclude_address_set", "[string]|string"),
    ("inbounds:tun.mtu", "integer"),
    ("inbounds:tun.udp_timeout", "integer|string"),
    ("inbounds:tun.udp_mapping", r#"""|"address_and_port_dependent"|"address_dependent"|"endpoint_independent""#),
    ("inbounds:tun.udp_filtering", r#"""|"address_and_port_dependent"|"address_dependent"|"endpoint_independent""#),
    ("inbounds:tun.udp_nat_max", "integer"),
    ("services:api.tag", "string"),
    ("services:api.listen", "string"),
    ("services:api.listen_port", "integer"),
    ("services:api.secret", "string"),
    ("services:api.access_control_allow_origin", "[string]|string"),
    ("services:api.access_control_allow_private_network", "boolean"),
    ("services:api.tls", "object"),
    ("services:api.dashboard", "boolean|object|string"),
    ("services:api.dashboard.enabled", "boolean"),
    ("services:api.dashboard.path", "string"),
    ("services:api.dashboard.download_url", "string"),
    ("services:api.dashboard.update_interval", "string"),
    ("services:api.dashboard.http_client", "object|string"),
    ("services", "[object]"),
    ("inbounds", "[object]"),
];

struct Document<'a>(&'a Value);

impl<'a> Document<'a> {
    fn variants(&self, node: &'a Value) -> Vec<&'a Value> {
        if let Some(reference) = node.get("$ref").and_then(Value::as_str) {
            return self.variants(self.0.pointer(reference.trim_start_matches('#')).unwrap());
        }
        let nested: Vec<_> = ["anyOf", "oneOf", "allOf"].iter().filter_map(|key| node.get(key)?.as_array()).flatten().collect();
        if nested.is_empty() { vec![node] } else { nested.into_iter().flat_map(|node| self.variants(node)).collect() }
    }

    fn kind(&self, node: &'a Value) -> String {
        let mut kinds = BTreeSet::new();
        for variant in self.variants(node) {
            if let Some(values) = variant.get("enum").and_then(Value::as_array) {
                kinds.extend(values.iter().map(Value::to_string));
            } else if let Some(items) = variant.get("items") {
                kinds.insert(format!("[{}]", self.kind(items)));
            } else {
                kinds.insert(variant.get("type").and_then(Value::as_str).unwrap_or("unknown").to_owned());
            }
        }
        kinds.into_iter().collect::<Vec<_>>().join("|")
    }

    fn step(&self, nodes: Vec<&'a Value>, step: &str) -> Vec<&'a Value> {
        let (key, of_type) = step.split_once(':').map_or((step, None), |(key, of_type)| (key, Some(of_type)));
        let found = nodes.into_iter().flat_map(|node| self.variants(node)).filter_map(|node| node.get("properties")?.get(key));
        let Some(of_type) = of_type else { return found.collect() };
        let is_type = |node: &Value| node.pointer("/properties/type").is_some_and(|kind| kind["const"] == of_type || kind["enum"] == json!([of_type]));
        found.flat_map(|list| self.variants(list)).filter_map(|list| list.get("items")).flat_map(|item| self.variants(item)).filter(|node| is_type(node)).collect()
    }

    fn find(&self, path: &str) -> Vec<&'a Value> {
        path.split('.').fold(vec![self.0], |nodes, step| self.step(nodes, step))
    }

    fn kind_at(&self, path: &str) -> Option<String> {
        let kinds: BTreeSet<String> = self.find(path).into_iter().map(|node| self.kind(node)).collect();
        (!kinds.is_empty()).then(|| kinds.into_iter().collect::<Vec<_>>().join(" / "))
    }
}

fn differences(schema: &Value) -> Vec<String> {
    let document = Document(schema);
    let mut differences = Vec::new();
    let mut compare = |path: String, expected: &str| {
        let kind = document.kind_at(&path);
        if kind.as_deref() != Some(expected) {
            differences.push(format!("{path}: expected {expected}, found {}", kind.as_deref().unwrap_or("nothing")));
        }
    };
    for (object, fields) in OWNED {
        fields.iter().for_each(|(key, expected)| compare(format!("{object}.{key}"), expected));
    }
    USED.iter().for_each(|(path, expected)| compare((*path).to_owned(), expected));
    for (object, fields) in OWNED {
        let known: BTreeSet<&str> = fields.iter().map(|(key, _)| *key).collect();
        for node in document.find(object).into_iter().flat_map(|node| document.variants(node)) {
            let keys = node.get("properties").and_then(Value::as_object).into_iter().flat_map(|properties| properties.keys());
            differences.extend(keys.filter(|key| !known.contains(key.as_str())).map(|key| format!("{object}.{key}: not handled")));
        }
    }
    differences
}

fn binary() -> Option<PathBuf> {
    let specified = std::env::var_os("SING_BOX_BIN").map(PathBuf::from);
    let required = specified.is_some() || std::env::var_os("CI").is_some();
    let binary = specified.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box"));
    if binary.is_file() {
        return Some(binary);
    }
    assert!(!required, "no sing-box binary at {}", binary.display());
    eprintln!("skipped: no sing-box binary at {}", binary.display());
    None
}

fn schema() -> Option<Value> {
    let output = std::process::Command::new(binary()?).arg("schema").output().unwrap();
    assert!(output.status.success());
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

#[test]
fn the_core_has_the_fields_monobox_writes() {
    let Some(schema) = schema() else { return };
    let differences = differences(&schema);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn only_field_sets_and_types_are_compared() {
    let Some(schema) = schema() else { return };
    let query_log = "/$defs/DNSQueryLogOptions/properties";
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut schema = schema.clone();
        change(schema.pointer_mut(query_log).unwrap());
        differences(&schema)
    };
    let unrelated = changed(&|fields| {
        fields["enabled"]["description"] = json!("text");
        fields["enabled"]["default"] = json!(true);
        fields["memory_size"]["minimum"] = json!(1);
        fields["path"]["examples"] = json!(["/var/log"]);
    });
    assert!(unrelated.is_empty(), "{unrelated:?}");
    assert_eq!(changed(&|fields| fields["added"] = json!({ "type": "string" })), ["experimental.dns_query_log.added: not handled"]);
    assert_eq!(changed(&|fields| drop(fields.as_object_mut().unwrap().remove("path"))), ["experimental.dns_query_log.path: expected string, found nothing"]);
    assert_eq!(
        changed(&|fields| fields["memory_size"] = json!({ "type": "string" })),
        ["experimental.dns_query_log.memory_size: expected integer, found string"]
    );
}
