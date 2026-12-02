use std::sync::Arc;

use gpui_kit::Context;
use app_state::outline::Schema;
use app_state::{Error, ErrorKind};
use app_state::profiles::{ProfileId, Profiles};
use std::collections::HashMap;

use super::{Digest, Model, Preview, blocking, hash};

impl Model {
    /// Reads and lays out profiles on a background thread, sharing selected content with its digest.
    pub(super) fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_revision += 1;
        let revision = self.preview_revision;
        let Some(schema) = self.schema.clone() else {
            self.preview = None;
            return;
        };
        let profiles = self.profiles.clone();
        let selected = self.selected_profile_id();
        let previous = self.preview.clone();
        let cached = self.digests.iter().map(|(&id, digest)| (id, digest.hash)).collect();
        let prepared = blocking(move || load_previews(&schema, &profiles, selected, previous, &cached));
        cx.spawn(async move |this, cx| {
            let (preview, digests) = prepared.await;
            this.update(cx, |m, cx| {
                if m.preview_revision != revision { return; }
                m.lay_out_selected(preview, cx);
                m.digests.extend(digests);
                cx.notify();
            }).ok();
        }).detach();
    }

    fn lay_out_selected(&mut self, preview: Option<Preview>, cx: &mut Context<Self>) {
        let changed = match (&self.preview, &preview) {
            (Some(before), Some(after)) => before.id != after.id || !Arc::ptr_eq(&before.content, &after.content),
            _ => true,
        };
        self.preview = preview;
        let Some(preview) = &mut self.preview else { return; };
        let id = preview.id;
        let content = preview.content.clone();
        let hash = preview.hash;
        preview.check = self.checks.get(&id).filter(|(h, _)| *h == hash).map(|(_, result)| result.clone());
        if !changed || preview.outline.is_err() || preview.check.is_some() {
            return;
        }
        let bundled = self.bundled.clone();
        cx.spawn(async move |this, cx| {
            let checked = content.clone();
            let result = blocking(move || {
                app_state::profiles::check_content(&checked)?;
                super::profiles::check_bundled(bundled.as_ref(), &checked)
            })
            .await;
            this.update(cx, |m, cx| {
                m.checks.insert(id, (hash, result.clone()));
                if let Some(preview) = m.preview.as_mut().filter(|p| p.id == id && p.content == content) {
                    preview.check = Some(result);
                    cx.notify();
                }
            }).ok();
        }).detach();
    }

    pub(super) fn load_schema(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let schema = blocking(move || bundled.schema());
        cx.spawn(async move |this, cx| match schema.await {
            Ok(schema) => this
                .update(cx, |m, cx| {
                    m.schema = Some(Arc::new(schema));
                    m.refresh_preview(cx);
                    cx.notify();
                })
                .ok(),
            Err(error) => {
                tracing::warn!(%error, "generating the bundled sing-box's schema");
                None
            }
        })
        .detach();
    }
}

fn load_previews(
    schema: &Schema,
    profiles: &Profiles,
    selected: ProfileId,
    previous: Option<Preview>,
    cached: &HashMap<ProfileId, u64>,
) -> (Option<Preview>, Vec<(ProfileId, Digest)>) {
    let mut preview = None;
    let mut digests = Vec::new();
    for profile in profiles.list() {
        let id = profile.id;
        let content: Arc<str> = match profiles.read(id) {
            Ok(content) => content.into(),
            Err(error) => {
                let error = Error::from(error);
                if selected == id {
                    preview = Some(Preview { id, content: "".into(), hash: 0, outline: Err(error.clone()), check: None });
                }
                digests.push((id, Digest { hash: 0, summary: Err(error) }));
                continue;
            }
        };
        let hash = hash(&content);
        if selected == id {
            let current = previous.as_ref().filter(|p| p.id == id && p.hash == hash && p.content == content).cloned().unwrap_or_else(|| {
                let outline = schema.outline(&content).map(Arc::new).map_err(invalid);
                Preview { id, content, hash, outline, check: None }
            });
            if cached.get(&id) != Some(&hash) {
                let summary = current.outline.as_ref().map(|o| o.summary()).map_err(Clone::clone);
                digests.push((id, Digest { hash, summary }));
            }
            preview = Some(current);
        } else if cached.get(&id) != Some(&hash) {
            let summary = schema.outline(&content).map(|o| o.summary()).map_err(invalid);
            digests.push((id, Digest { hash, summary }));
        }
    }
    (preview, digests)
}

/// Content that does not parse.
fn invalid(error: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::InvalidProfile, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_state::profiles::{Checked, Source};

    fn schema() -> Schema {
        Schema::parse(r#"{"properties":{"outbounds":{"type":"array","items":{"type":"object","properties":{"type":{},"tag":{}}}}}}"#).unwrap()
    }

    #[test]
    fn preview_and_digest_share_content_and_reuse_unchanged_outline() {
        let dir = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(dir.path()).unwrap();
        let text = r#"{"outbounds":[{"type":"direct","tag":"a"}]}"#;
        let id = profiles.create("a", Source::Local, &Checked::new(text.into()).unwrap()).unwrap();
        let schema = schema();
        let (preview, digests) = load_previews(&schema, &profiles, id, None, &HashMap::new());
        let preview = preview.unwrap();
        assert_eq!(preview.content.as_ref(), text);
        let digest = &digests.iter().find(|(key, _)| *key == id).unwrap().1;
        assert_eq!(digest.hash, preview.hash);
        assert_eq!(digest.summary.as_ref().unwrap(), &preview.outline.as_ref().unwrap().summary());
        let cached = digests.into_iter().map(|(id, digest)| (id, digest.hash)).collect();
        let outline = preview.outline.as_ref().unwrap().clone();
        let (same, digests) = load_previews(&schema, &profiles, id, Some(preview), &cached);
        assert!(Arc::ptr_eq(&outline, same.as_ref().unwrap().outline.as_ref().unwrap()));
        assert!(digests.is_empty());
        profiles.write(id, &Checked::new(r#"{"outbounds":[]}"#.into()).unwrap()).unwrap();
        let (changed, digests) = load_previews(&schema, &profiles, id, same, &cached);
        assert!(!Arc::ptr_eq(&outline, changed.as_ref().unwrap().outline.as_ref().unwrap()));
        assert_eq!(digests.len(), 1);
        assert_eq!(digests[0].1.summary.as_ref().unwrap().outbounds, Some(0));
    }

    #[test]
    fn preview_and_digest_share_parse_and_read_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(dir.path()).unwrap();
        let id = profiles.create("a", Source::Local, &Checked::new("{}".into()).unwrap()).unwrap();
        let path = profiles.content_path(id);
        std::fs::write(&path, "{").unwrap();
        let schema = schema();
        let (preview, digests) = load_previews(&schema, &profiles, id, None, &HashMap::new());
        let preview = preview.unwrap();
        let digest = &digests.iter().find(|(key, _)| *key == id).unwrap().1;
        assert_eq!(preview.outline.as_ref().unwrap_err(), digest.summary.as_ref().unwrap_err());
        assert_eq!(preview.hash, digest.hash);
        assert_eq!(preview.outline.as_ref().unwrap_err().kind(), &ErrorKind::InvalidProfile);
        std::fs::remove_file(&path).unwrap();
        let (preview, digests) = load_previews(&schema, &profiles, id, Some(preview), &HashMap::new());
        let preview = preview.unwrap();
        let digest = &digests.iter().find(|(key, _)| *key == id).unwrap().1;
        assert_eq!(preview.outline.as_ref().unwrap_err(), digest.summary.as_ref().unwrap_err());
        assert_eq!(preview.outline.as_ref().unwrap_err().kind(), &ErrorKind::FileNotFound);
        assert_eq!(digest.hash, 0);
        // Recreated empty, the file no longer fails to read but to parse.
        std::fs::write(&path, "").unwrap();
        let (preview, _) = load_previews(&schema, &profiles, id, Some(preview), &HashMap::new());
        assert_eq!(preview.unwrap().outline.as_ref().unwrap_err().kind(), &ErrorKind::InvalidProfile);
    }
}
