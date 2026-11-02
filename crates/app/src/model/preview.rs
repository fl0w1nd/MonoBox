use std::sync::Arc;

use gpui_kit::Context;

use super::{Digest, Model, Preview, blocking, hash};

impl Model {
    /// Lays out the selected profile again if it or its content changed, has the bundled core
    /// check it, then summarizes the other profiles that changed.
    pub(super) fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        self.lay_out_selected(cx);
        self.refresh_digests(cx);
    }

    fn lay_out_selected(&mut self, cx: &mut Context<Self>) {
        let (Some(schema), Some(id)) = (self.schema.clone(), self.settings.selected) else {
            self.preview = None;
            return;
        };
        let content = match self.profiles.read(id) {
            Ok(content) => content,
            Err(error) => {
                self.preview = Some(Preview { id, content: String::new(), outline: Err(error.to_string()), check: None });
                return;
            }
        };
        if self.preview.as_ref().is_some_and(|p| p.id == id && p.content == content) {
            return;
        }
        let outline = schema.outline(&content).map(Arc::new).map_err(|e| e.to_string());
        let parsed = outline.is_ok();
        let hash = hash(&content);
        let checked = self.checks.get(&id).filter(|(h, _)| *h == hash).map(|(_, result)| result.clone());
        let cached = checked.is_some();
        self.preview = Some(Preview { id, content: content.clone(), outline, check: checked });
        if !parsed || cached {
            return;
        }
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let checked = content.clone();
            let result = blocking(move || check(&checked)).await;
            this.update(cx, |m, cx| {
                m.checks.insert(id, (hash, result.clone()));
                if let Some(preview) = m.preview.as_mut().filter(|p| p.id == id && p.content == content) {
                    preview.check = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Summarizes the profiles whose content changed: the selected one from its preview, the
    /// others on a background thread.
    fn refresh_digests(&mut self, cx: &mut Context<Self>) {
        let Some(schema) = self.schema.clone() else { return };
        let mut stale = Vec::new();
        for profile in &self.list {
            let id = profile.id;
            let content = match self.profiles.read(id) {
                Ok(content) => content,
                Err(error) => {
                    self.digests.insert(id, Digest { hash: 0, summary: Err(error.to_string()) });
                    continue;
                }
            };
            let hash = hash(&content);
            if self.digests.get(&id).is_some_and(|d| d.hash == hash) {
                continue;
            }
            match self.preview.as_ref().filter(|p| p.id == id && p.content == content) {
                Some(preview) => {
                    let summary = preview.outline.as_ref().map(|o| o.summary()).map_err(Clone::clone);
                    self.digests.insert(id, Digest { hash, summary });
                }
                None => stale.push((id, hash, content)),
            }
        }
        if stale.is_empty() {
            return;
        }
        let summarized = blocking(move || {
            stale
                .into_iter()
                .map(|(id, hash, content)| (id, Digest { hash, summary: schema.outline(&content).map(|o| o.summary()).map_err(|e| e.to_string()) }))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let digests = summarized.await;
            this.update(cx, |m, cx| {
                for (id, digest) in digests {
                    if m.list.iter().any(|p| p.id == id) {
                        m.digests.insert(id, digest);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
