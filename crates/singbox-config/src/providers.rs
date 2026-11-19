//! The remote entries of `providers` (outbound providers): what the core requests for each, so
//! the same request can be made outside the core.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::Error;

/// A remote provider's request: its URL, the User-Agent it sets (None: the core's own) and its
/// extra headers, one pair per value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProvider {
    pub tag: String,
    pub url: String,
    pub user_agent: Option<String>,
    pub headers: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    providers: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    user_agent: String,
    #[serde(default)]
    headers: BTreeMap<String, Values>,
}

/// A header's value: one string or a list.
#[derive(Deserialize)]
#[serde(untagged)]
enum Values {
    One(String),
    Many(Vec<String>),
}

/// The `remote` providers of a profile's content (JSON with comments), in order. Entries of other
/// types and remote entries without a URL are left out.
pub fn remote_providers(text: &str) -> Result<Vec<RemoteProvider>, Error> {
    let document: Document = serde_json::from_reader(json_comments::StripComments::new(text.as_bytes()))?;
    Ok(document
        .providers
        .into_iter()
        .filter(|entry| entry.kind == "remote" && !entry.url.trim().is_empty())
        .map(|entry| RemoteProvider {
            tag: entry.tag,
            url: entry.url.trim().to_owned(),
            user_agent: (!entry.user_agent.is_empty()).then_some(entry.user_agent),
            headers: entry
                .headers
                .into_iter()
                .flat_map(|(name, values)| {
                    let values = match values {
                        Values::One(value) => vec![value],
                        Values::Many(values) => values,
                    };
                    values.into_iter().map(move |value| (name.clone(), value))
                })
                .collect(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_remote_providers_with_their_request() {
        let text = r#"{
          // comment
          "providers": [
            {"type": "remote", "tag": "a", "url": " https://a.example/sub ", "user_agent": "clash", "headers": {"X-One": "1", "X-Many": ["2", "3"]}},
            {"type": "local", "tag": "b", "path": "nodes.json"},
            {"type": "remote", "tag": "c", "url": ""},
            {"type": "remote", "tag": "d", "url": "https://d.example"}
          ],
          "outbounds": []
        }"#;
        assert_eq!(remote_providers(text).unwrap(), [
            RemoteProvider {
                tag: "a".into(),
                url: "https://a.example/sub".into(),
                user_agent: Some("clash".into()),
                headers: vec![("X-Many".into(), "2".into()), ("X-Many".into(), "3".into()), ("X-One".into(), "1".into())],
            },
            RemoteProvider { tag: "d".into(), url: "https://d.example".into(), user_agent: None, headers: vec![] },
        ]);
    }

    #[test]
    fn no_providers_is_empty_and_bad_json_is_an_error() {
        assert_eq!(remote_providers(r#"{"outbounds": []}"#).unwrap(), []);
        assert!(remote_providers("{").is_err());
    }
}
