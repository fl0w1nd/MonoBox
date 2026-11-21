use std::path::PathBuf;
use std::time::Duration;

use app_state::{format, paths, remote};
use app_state::profiles::{DEFAULT_ID, Place, Profile, ProfileId, Remote, Settings, Source};
use gpui_kit::{ClipboardItem, Context, PathPromptOptions, Task};
use helper_api::proto::CoreState;

use super::{Model, NewKind, NewProfile, RemoteSettings, blocking};

impl Model {
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.list = self.profiles.list();
        self.updates.retain(&self.list);
        self.provider_usages.retain(&self.list);
        self.checks.retain(|id, _| self.list.iter().any(|p| p.id == *id));
        self.digests.retain(|id, _| self.list.iter().any(|p| p.id == *id));
        self.refresh_preview(cx);
    }

    pub fn profile(&self, id: ProfileId) -> Option<&Profile> {
        self.list.iter().find(|p| p.id == id)
    }

    /// The profile a switch starts the core with.
    pub fn selected(&self) -> ProfileId {
        self.profiles.selected(&self.settings)
    }

    pub fn selected_profile(&self) -> Option<&Profile> {
        self.profile(self.selected())
    }

    /// Makes `change` to the settings once it is saved; a failed save is shown and changes
    /// nothing. Whether the settings changed.
    pub(super) fn update_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) -> bool {
        match self.profiles.update_settings(&self.settings, change) {
            Ok(Some(settings)) => {
                self.settings = settings;
                cx.notify();
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.show_error("保存设置", error, cx);
                false
            }
        }
    }

    /// Whether `id` became the selected profile.
    pub fn select(&mut self, id: ProfileId, cx: &mut Context<Self>) -> bool {
        let selected = self.update_settings(|s| s.selected = Some(id), cx);
        if selected {
            self.refresh_preview(cx);
        }
        selected
    }

    /// Picks the profile a switch runs; a running core switches to it at once, and the pick goes
    /// back to the profile the core runs when that fails.
    pub fn pick_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let before = self.selected();
        if before == id {
            return;
        }
        if self.select(id, cx) && self.running() {
            let name = self.selected_profile().map(|p| p.name.clone()).unwrap_or_default();
            self.apply_then(self.switches(), true, format!("切换配置 {name}"), None, cx, move |m, succeeded, cx| {
                if !succeeded && m.selected() == id && m.profile(before).is_some() {
                    m.select(before, cx);
                }
            });
        }
    }

    /// Asks for JSON files and imports each as a local profile.
    pub fn import(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("导入".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update(cx, |m, cx| m.import_paths(paths, cx)).ok();
        })
        .detach();
    }

    /// Imports files (picked, or dropped on the window) as local profiles; the first is picked, as
    /// [`Self::pick_profile`] does.
    pub fn import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut imported = Vec::new();
        for path in paths {
            match self.profiles.import(&path, None) {
                Ok(id) => imported.push(id),
                Err(error) => self.fail(format!("导入 {}", path.display()), error),
            }
        }
        self.reload(cx);
        for &id in &imported {
            self.probe_providers(id, cx);
        }
        if let Some(&first) = imported.first() {
            self.pick_profile(first, cx);
        }
        cx.notify();
    }

    /// Creates a profile; a remote one is downloaded first and not created if that fails. The new
    /// profile becomes the selected one (switched to if the core runs, like picking it). Resolves
    /// with what went wrong, for the dialog to show.
    pub fn create(&mut self, request: NewProfile, cx: &mut Context<Self>) -> Task<Result<ProfileId, String>> {
        let name = request.name.trim().to_owned();
        let check = self.checker();
        let content = match request.kind {
            NewKind::Blank => {
                let name = if name.is_empty() { "新配置".to_owned() } else { name };
                let result = self.profiles.create(&name, Source::Local, app_state::profiles::DEFAULT_CONFIG).map_err(|e| e.to_string());
                return Task::ready(self.created(result, cx));
            }
            NewKind::File(path) => {
                let result = self.profiles.import(&path, Some(&name)).map_err(|e| e.to_string());
                return Task::ready(self.created(result, cx));
            }
            NewKind::Remote(settings) => {
                if let Err(error) = remote::check_url(&settings.url) {
                    return Task::ready(Err(error));
                }
                let url = settings.url.trim().to_owned();
                let fetch = self.downloader.fetch(url.clone(), self.download_proxy(), self.core_version());
                (name, RemoteSettings { url, ..settings }, fetch)
            }
        };
        let (name, settings, fetch) = content;
        cx.spawn(async move |this, cx| {
            let download = fetch.await?;
            let download = blocking(move || check(&download.text).map(|()| download)).await?;
            this.update(cx, |m, cx| {
                // An empty name: the one the response gives, else the host.
                let name = match name.is_empty() {
                    true => download.title.or_else(|| remote::name_from_url(&settings.url)).unwrap_or_else(|| "远程配置".into()),
                    false => name,
                };
                let mut remote = Remote::new(settings.url, settings.auto_update, settings.interval_minutes, format::now_ms());
                remote.subscription = download.subscription;
                let result = m.profiles.create(&name, Source::Remote(remote), &download.text);
                m.created(result.map_err(|e| e.to_string()), cx)
            })
            .map_err(|e| e.to_string())?
        })
    }

    fn created(&mut self, result: Result<ProfileId, String>, cx: &mut Context<Self>) -> Result<ProfileId, String> {
        let id = result?;
        self.reload(cx);
        self.probe_providers(id, cx);
        self.pick_profile(id, cx);
        cx.notify();
        Ok(id)
    }

    /// Renames a profile and changes its remote settings. A new URL is downloaded first and
    /// nothing changes if that fails. Resolves with what went wrong, for the dialog to show.
    pub fn edit(&mut self, id: ProfileId, name: String, remote: Option<RemoteSettings>, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let old = self.profile(id).and_then(Profile::remote).cloned();
        let (Some(old), Some(settings)) = (old, remote) else {
            return Task::ready(self.edited(id, &name, Source::Local, None, cx));
        };
        if let Err(error) = remote::check_url(&settings.url) {
            return Task::ready(Err(error));
        }
        let url = settings.url.trim().to_owned();
        let changed = url != old.url;
        let fetch = changed.then(|| self.downloader.fetch(url.clone(), self.download_proxy(), self.core_version()));
        let source = move |last_updated, subscription| {
            Source::Remote(Remote { subscription, ..Remote::new(url.clone(), settings.auto_update, settings.interval_minutes, last_updated) })
        };
        let Some(fetch) = fetch else {
            return Task::ready(self.edited(id, &name, source(old.last_updated, old.subscription), None, cx));
        };
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let download = fetch.await?;
            let download = blocking(move || check(&download.text).map(|()| download)).await?;
            this.update(cx, |m, cx| {
                m.updates.clear_error(id);
                m.edited(id, &name, source(format::now_ms(), download.subscription), Some(&download.text), cx)?;
                m.probe_providers(id, cx);
                m.reload_if_running(id, true, "保存".into(), cx);
                Ok(())
            })
            .map_err(|e| e.to_string())?
        })
    }

    fn edited(&mut self, id: ProfileId, name: &str, source: Source, download: Option<&str>, cx: &mut Context<Self>) -> Result<(), String> {
        self.profiles.edit(id, name, source, download).map_err(|e| e.to_string())?;
        self.reload(cx);
        cx.notify();
        Ok(())
    }

    pub fn read_profile(&self, id: ProfileId) -> Result<String, String> {
        self.profiles.read(id).map_err(|e| e.to_string())
    }

    /// Checks and saves a local profile's content; the running core reloads if it is the
    /// selected one.
    pub fn save_content(&mut self, id: ProfileId, content: String, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let content = blocking(move || check(&content).map(|()| content)).await?;
            this.update(cx, |m, cx| {
                m.profiles.write(id, &content).map_err(|e| e.to_string())?;
                m.reload(cx);
                m.probe_providers(id, cx);
                m.reload_if_running(id, true, "保存".into(), cx);
                cx.notify();
                Ok(())
            })
            .map_err(|e| e.to_string())?
        })
    }

    /// Checks a profile's content the way a start would: it parses, and the bundled sing-box (when
    /// there is one) accepts it.
    pub(super) fn checker(&self) -> impl FnOnce(&str) -> Result<(), String> + Send + 'static {
        let bundled = self.bundled.clone();
        move |content| {
            app_state::profiles::check_content(content)?;
            match bundled {
                Some(bundled) => bundled.check_config(content),
                None => Ok(()),
            }
        }
    }

    /// The running core's own proxy, for downloads while it runs; otherwise the downloader
    /// connects directly.
    fn download_proxy(&self) -> Option<String> {
        if self.core_state() != Some(CoreState::Started) {
            return None;
        }
        Some(format!("http://127.0.0.1:{}", self.proxy_port()))
    }

    /// Downloads a remote profile again. `manual` reports a failure as a toast; an automatic
    /// update only records a failure, shown on its row. A download whose URL the profile no longer
    /// has by the time it ends (edited or removed meanwhile) is dropped, failed or not.
    pub fn update_remote(&mut self, id: ProfileId, manual: bool, cx: &mut Context<Self>) {
        let Some(remote) = self.profile(id).and_then(Profile::remote).cloned() else { return };
        if !self.updates.start(id) {
            return;
        }
        cx.notify();
        let url = remote.url;
        let fetch = self.downloader.fetch(url.clone(), self.download_proxy(), self.core_version());
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let result = async {
                let download = fetch.await?;
                blocking(move || check(&download.text).map(|()| download)).await
            }
            .await;
            this.update(cx, |m, cx| {
                if !m.profiles.has_url(id, &url) {
                    tracing::info!("dropped the download of a URL the profile no longer has");
                    m.updates.finish(id, None, format::now_ms());
                    cx.notify();
                    return;
                }
                let result = result.and_then(|download| {
                    m.profiles.store_download(id, &download.text, download.subscription, format::now_ms()).map_err(|e| e.to_string())
                });
                m.reload(cx);
                m.updates.finish(id, result.as_ref().err().map(String::as_str), format::now_ms());
                let name = m.profile(id).map(|p| p.name.clone()).unwrap_or_default();
                match result {
                    Ok(changed) => {
                        tracing::info!(name, changed, "updated remote profile");
                        m.probe_providers(id, cx);
                        m.reload_if_running(id, changed, format!("更新 {name}"), cx);
                    }
                    Err(error) => {
                        tracing::warn!(name, %error, "updating remote profile");
                        if manual {
                            m.fail(format!("更新 {name}"), error);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Updates every remote profile.
    pub fn update_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.list.iter().filter(|p| p.remote().is_some()).map(|p| p.id).collect();
        for id in ids {
            self.update_remote(id, true, cx);
        }
    }

    /// Every minute, the remote profiles whose interval has passed update themselves.
    pub(super) fn schedule_updates(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Give the helper connection a moment, so a download can use the running core.
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let started = this.update(cx, |m, cx| {
                let ids: Vec<_> = m.list.iter().map(|p| p.id).collect();
                for id in ids {
                    m.probe_providers(id, cx);
                }
            });
            if started.is_err() {
                return;
            }
            loop {
                let alive = this.update(cx, |m, cx| {
                    let now = format::now_ms();
                    let due = m.updates.due(&m.list, now);
                    for id in due {
                        m.update_remote(id, false, cx);
                    }
                    // "3 分钟前" moves on.
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(60)).await;
            }
        })
        .detach();
    }

    /// Requests each remote provider the profile's content names, as the core would, and keeps
    /// what their `subscription-userinfo` reports. Runs whether or not the core does; a profile
    /// without remote providers has no results.
    pub(super) fn probe_providers(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let providers = self.profiles.read(id).ok().and_then(|text| remote::remote_providers(&text).ok()).unwrap_or_default();
        let round = self.provider_usages.start(id, &providers);
        let (proxy, core_version) = (self.download_proxy(), self.probe_core_version());
        let probes: Vec<_> = providers
            .into_iter()
            .map(|provider| (provider.tag.clone(), provider.url.clone(), self.downloader.probe(provider, proxy.clone(), core_version.clone())))
            .collect();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut usages = Vec::with_capacity(probes.len());
            for (tag, url, probe) in probes {
                usages.push(remote::ProviderUsage { tag, url, subscription: probe.await });
            }
            this.update(cx, |m, cx| {
                if m.provider_usages.finish(id, round, usages) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// After a profile's content changed: the core reloads it if it is the one running.
    fn reload_if_running(&mut self, id: ProfileId, changed: bool, operation: String, cx: &mut Context<Self>) {
        if remote::should_reload(id, self.selected(), self.running(), changed) {
            self.apply(self.switches(), true, operation, None, cx);
        }
    }

    /// Copies a profile into a new local one, right after it.
    pub fn duplicate(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        match self.profiles.duplicate(id) {
            Ok(copy) => {
                self.reload(cx);
                self.probe_providers(copy, cx);
            }
            Err(error) => self.fail("复制为新配置", error),
        }
        cx.notify();
    }

    pub fn place(&mut self, id: ProfileId, place: Place, cx: &mut Context<Self>) {
        if let Err(error) = self.profiles.place(id, place) {
            self.fail("移动", error);
        }
        self.reload(cx);
        cx.notify();
    }

    pub fn remove(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if self.running() && self.selected() == id {
            return;
        }
        if let Err(error) = self.profiles.remove(id) {
            self.fail("删除", error);
        }
        self.reload(cx);
        cx.notify();
    }

    /// Saves a profile's content to a file the user picks.
    pub fn export(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let (Some(profile), Ok(content)) = (self.profile(id), self.profiles.read(id)) else { return };
        let path = cx.prompt_for_new_path(&paths::downloads(), Some(&format!("{}.json", profile.name)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let result = std::fs::write(&path, content);
            this.update(cx, |m, cx| {
                if let Err(error) = result {
                    m.fail("导出", error);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows a profile's file in Finder or Explorer.
    pub fn reveal_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if id == DEFAULT_ID {
            return;
        }
        let path = self.profiles.content_path(id);
        match paths::reveal(&path) {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => {
                self.fail(format!("打开 {}", path.display()), error);
                cx.notify();
            }
        }
    }

    pub fn copy_url(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let Some(url) = self.profile(id).and_then(Profile::remote).map(|r| r.url.clone()) else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        cx.notify();
    }

    /// Shows a log directory in Finder or Explorer.
    pub fn reveal(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
        match paths::open(&dir) {
            // Reaped off the UI thread; `open` returns once Finder has the request.
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => {
                self.fail(format!("打开 {}", dir.display()), error);
                cx.notify();
            }
        }
    }
}
