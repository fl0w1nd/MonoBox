//! A profile laid out by the core's own JSON schema (`sing-box schema`), so the layout follows
//! whatever the bundled build supports. From the schema alone: which `oneOf` branch an item is
//! (by its `type` or `action`), the fields that branch requires, which fields name other items
//! (`x-tag-reference`), and for rules, which fields match (the first `allOf` part) and which act.
//! Nothing here knows a protocol.

use serde_json::{Map, Value};

use crate::Error;

/// The schema the bundled core generates.
pub struct Schema {
    root: Value,
}

/// Where items of each reference kind are listed: (section, list) — a top-level list has its
/// own key as both.
const TARGETS: &[(&str, &[(&str, &str)])] = &[
    ("outbound", &[("outbounds", "outbounds"), ("endpoints", "endpoints")]),
    ("inbound", &[("inbounds", "inbounds"), ("endpoints", "endpoints")]),
    ("provider", &[("providers", "providers")]),
    ("http_client", &[("http_clients", "http_clients")]),
    ("rule_set", &[("route", "rule_set")]),
    ("dns_server", &[("dns", "servers")]),
    ("network_namespace", &[("network_namespaces", "network_namespaces")]),
    ("certificate_provider", &[("certificate_providers", "certificate_providers")]),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    /// In the schema's order; only what the profile has.
    pub sections: Vec<Section>,
}

/// A top-level key: an object's set fields and its lists of objects, or one list.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub key: String,
    pub fields: Vec<Field>,
    pub lists: Vec<List>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct List {
    pub key: String,
    pub entries: Entries,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entries {
    Items(Vec<Item>),
    Rules(Vec<Rule>),
}

impl Entries {
    pub fn len(&self) -> usize {
        match self {
            Entries::Items(items) => items.len(),
            Entries::Rules(rules) => rules.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// An element of a list such as `outbounds`.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub tag: Option<String>,
    /// Its `type`.
    pub kind: Option<String>,
    /// Fields its branch requires, other than `type` and `tag`, that name nothing.
    pub required: Vec<Field>,
    /// Fields that name other items.
    pub links: Vec<Field>,
    /// Every field it sets but `type` and `tag`.
    pub fields: Vec<Field>,
}

/// An element of a list whose schema is matchers plus an action, such as `route.rules`.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub matches: Vec<Field>,
    /// The action it sets, or the default its schema gives.
    pub action: String,
    /// Action fields that name other items.
    pub targets: Vec<Field>,
    /// Every field it sets, the action included.
    pub fields: Vec<Field>,
}

/// One set field; nested objects are flattened into dotted keys.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub key: String,
    pub value: Shown,
    pub reference: Option<Reference>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Text(String),
    /// A list of objects, by its length.
    Objects(usize),
}

/// Tags of another kind of item.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    pub kind: String,
    pub tags: Vec<String>,
}

/// How much a profile holds, as the summary strip counts it. `None`: the profile has no such
/// section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Outbounds and endpoints.
    pub outbounds: Option<usize>,
    pub providers: Option<usize>,
    pub inbounds: Option<usize>,
    /// Route rules.
    pub route: Option<usize>,
    /// DNS rules.
    pub dns: Option<usize>,
    /// Sections not counted above.
    pub other: usize,
}

/// Sections the summary counts on their own.
const COUNTED: &[&str] = &["outbounds", "endpoints", "providers", "inbounds", "route", "dns"];

/// Where an item is: section, list and index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location {
    pub section: String,
    pub list: String,
    pub index: usize,
}

/// An object schema flattened from `$ref`, `allOf` and the `oneOf` branch a value takes.
#[derive(Default)]
struct Shape<'a> {
    properties: Vec<(&'a str, &'a Value)>,
    required: Vec<&'a str>,
    /// The `allOf` parts, in order.
    parts: Vec<Shape<'a>>,
}

impl<'a> Shape<'a> {
    fn get(&self, key: &str) -> Option<&'a Value> {
        self.properties.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
}

impl Schema {
    pub fn parse(text: &str) -> Result<Self, Error> {
        Ok(Self { root: serde_json::from_str(text)? })
    }

    /// Lays out a profile (comments allowed, as for sing-box).
    pub fn outline(&self, profile: &str) -> Result<Outline, Error> {
        let value: Value = serde_json::from_reader(json_comments::StripComments::new(profile.as_bytes()))?;
        let empty = Map::new();
        let config = value.as_object().unwrap_or(&empty);
        let mut sections = Vec::new();
        for (key, node) in self.root.get("properties").and_then(Value::as_object).into_iter().flatten() {
            let Some(value) = config.get(key) else { continue };
            let node = self.deref(node);
            let section = match value {
                Value::Array(items) => Section {
                    key: key.clone(),
                    fields: Vec::new(),
                    lists: vec![self.list(key, items, node.get("items").unwrap_or(&Value::Null))],
                },
                Value::Object(object) => {
                    let shape = self.resolve(node, value);
                    let (lists, rest): (Vec<_>, Vec<_>) = object.iter().partition(|(_, v)| is_object_list(v));
                    Section {
                        key: key.clone(),
                        fields: self.fields(rest.into_iter(), &shape, ""),
                        lists: lists
                            .into_iter()
                            .map(|(k, v)| {
                                let items = shape.get(k).map(|p| self.deref(p)).and_then(|p| p.get("items")).unwrap_or(&Value::Null);
                                self.list(k, v.as_array().map(Vec::as_slice).unwrap_or_default(), items)
                            })
                            .collect(),
                    }
                }
                _ => continue,
            };
            sections.push(section);
        }
        Ok(Outline { sections })
    }

    fn list(&self, key: &str, items: &[Value], schema: &Value) -> List {
        let is_rules = items.first().is_some_and(|first| self.resolve(schema, first).parts.len() > 1);
        let entries = if is_rules {
            Entries::Rules(items.iter().map(|v| self.rule(v, schema)).collect())
        } else {
            Entries::Items(items.iter().map(|v| self.item(v, schema)).collect())
        };
        List { key: key.to_owned(), entries }
    }

    fn item(&self, value: &Value, schema: &Value) -> Item {
        let shape = self.resolve(schema, value);
        let fields: Vec<Field> = match value.as_object() {
            Some(object) => self.fields(object.iter().filter(|(k, _)| *k != "type" && *k != "tag"), &shape, ""),
            None => Vec::new(),
        };
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Item {
            tag: text("tag"),
            kind: text("type"),
            required: fields.iter().filter(|f| f.reference.is_none() && shape.required.contains(&f.key.as_str())).cloned().collect(),
            links: fields.iter().filter(|f| f.reference.as_ref().is_some_and(|r| !r.tags.is_empty())).cloned().collect(),
            fields,
        }
    }

    fn rule(&self, value: &Value, schema: &Value) -> Rule {
        let shape = self.resolve(schema, value);
        let matcher: Vec<&str> = shape.parts.first().map(|p| p.properties.iter().map(|(k, _)| *k).collect()).unwrap_or_default();
        let fields: Vec<Field> = match value.as_object() {
            Some(object) => self.fields(object.iter(), &shape, ""),
            None => Vec::new(),
        };
        let top = |f: &Field| f.key.split('.').next().unwrap_or_default().to_owned();
        let action = value.get("action").and_then(Value::as_str).map(str::to_owned).or_else(|| {
            // Left out: the default is the action branch the value took, the first.
            let part = shape.parts.last()?;
            Some(self.deref(part.get("action")?).get("const")?.as_str()?.to_owned())
        });
        Rule {
            matches: fields.iter().filter(|f| f.key != "type" && matcher.contains(&top(f).as_str())).cloned().collect(),
            action: action.unwrap_or_default(),
            targets: fields
                .iter()
                .filter(|f| !matcher.contains(&top(f).as_str()) && f.reference.as_ref().is_some_and(|r| !r.tags.is_empty()))
                .cloned()
                .collect(),
            fields,
        }
    }

    fn fields<'v>(&self, entries: impl Iterator<Item = (&'v String, &'v Value)>, shape: &Shape, prefix: &str) -> Vec<Field> {
        let mut out = Vec::new();
        for (key, value) in entries {
            let property = shape.get(key);
            let path = format!("{prefix}{key}");
            match value {
                Value::Object(object) => {
                    let inner = property.map(|p| self.resolve(p, value)).unwrap_or_default();
                    out.extend(self.fields(object.iter(), &inner, &format!("{path}.")));
                }
                _ if is_object_list(value) => {
                    out.push(Field { key: path, value: Shown::Objects(value.as_array().map_or(0, Vec::len)), reference: None });
                }
                _ => {
                    let reference = property.and_then(|p| self.reference_kind(p)).map(|kind| Reference {
                        kind: kind.to_owned(),
                        tags: scalars(value).into_iter().filter(|t| !t.is_empty()).collect(),
                    });
                    out.push(Field { key: path, value: Shown::Text(scalars(value).join(", ")), reference });
                }
            }
        }
        out
    }

    fn reference_kind<'s>(&'s self, node: &'s Value) -> Option<&'s str> {
        let node = self.deref(node);
        if let Some(kind) = node.get("x-tag-reference").and_then(Value::as_str) {
            return Some(kind);
        }
        if let Some(items) = node.get("items") {
            return self.reference_kind(items);
        }
        ["anyOf", "oneOf"].iter().filter_map(|k| node.get(*k)?.as_array()).flatten().find_map(|b| self.reference_kind(b))
    }

    fn deref<'s>(&'s self, mut node: &'s Value) -> &'s Value {
        while let Some(path) = node.get("$ref").and_then(Value::as_str) {
            match path.rsplit('/').next().and_then(|name| self.root.get("$defs")?.get(name)) {
                Some(target) => node = target,
                None => break,
            }
        }
        node
    }

    fn resolve<'s>(&'s self, node: &'s Value, value: &Value) -> Shape<'s> {
        let node = self.deref(node);
        if let Some(parts) = node.get("allOf").and_then(Value::as_array) {
            let mut shape = Shape::default();
            for part in parts {
                let part = self.resolve(part, value);
                shape.properties.extend(part.properties.iter().copied());
                shape.required.extend(part.required.iter().copied());
                shape.parts.push(part);
            }
            return shape;
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(branches) = node.get(key).and_then(Value::as_array) {
                let branch = branches.iter().find(|b| self.fits(b, value)).or(branches.first());
                return branch.map(|b| self.resolve(b, value)).unwrap_or_default();
            }
        }
        Shape {
            properties: node.get("properties").and_then(Value::as_object).into_iter().flatten().map(|(k, v)| (k.as_str(), v)).collect(),
            required: node.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect(),
            parts: Vec::new(),
        }
    }

    /// Whether a branch takes this value: for an object, every `const` or `enum` it sets agrees
    /// (a discriminator left out takes the default, which the first branch carries).
    fn fits(&self, branch: &Value, value: &Value) -> bool {
        let node = self.deref(branch);
        let kind = node.get("type").and_then(Value::as_str);
        let Value::Object(object) = value else {
            return kind.is_none_or(|kind| json_type(value) == kind || (kind == "number" && value.is_number()));
        };
        if kind.is_some_and(|kind| kind != "object") {
            return false;
        }
        self.resolve(branch, value).properties.iter().all(|(key, property)| {
            let property = self.deref(property);
            object.get(*key).is_none_or(|v| {
                property.get("const").is_none_or(|c| c == v)
                    && property.get("enum").and_then(Value::as_array).is_none_or(|e| e.contains(v))
            })
        })
    }
}

impl Outline {
    pub fn section(&self, key: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.key == key)
    }

    pub fn list(&self, section: &str, list: &str) -> Option<&List> {
        self.section(section)?.lists.iter().find(|l| l.key == list)
    }

    pub fn summary(&self) -> Summary {
        let len = |section: &str, list: &str| self.list(section, list).map(|l| l.entries.len());
        let rules = |section: &str| self.section(section).map(|_| len(section, "rules").unwrap_or(0));
        let outbounds = match (len("outbounds", "outbounds"), len("endpoints", "endpoints")) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        };
        Summary {
            outbounds,
            providers: len("providers", "providers"),
            inbounds: len("inbounds", "inbounds"),
            route: rules("route"),
            dns: rules("dns"),
            other: self.sections.iter().filter(|s| !COUNTED.contains(&s.key.as_str())).count(),
        }
    }

    /// The item a reference names.
    pub fn find(&self, kind: &str, tag: &str) -> Option<Location> {
        let (_, places) = TARGETS.iter().find(|(k, _)| *k == kind)?;
        places.iter().find_map(|(section, list)| {
            let Entries::Items(items) = &self.list(section, list)?.entries else { return None };
            let index = items.iter().position(|item| item.tag.as_deref() == Some(tag))?;
            Some(Location { section: (*section).to_owned(), list: (*list).to_owned(), index })
        })
    }
}

fn is_object_list(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.iter().any(Value::is_object))
}

fn scalars(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().flat_map(scalars).collect(),
        Value::String(s) => vec![s.clone()],
        Value::Null => Vec::new(),
        other => vec![other.to_string()],
    }
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
