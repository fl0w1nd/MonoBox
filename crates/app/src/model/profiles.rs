use std::path::PathBuf;
use std::time::Duration;

use app_state::{Error, format, paths, remote};
use helper_api::proto::CoreState;
use app_state::profiles::{Checked, DEFAULT_ID, Profile, ProfileId, ReorderPosition, Remote, Settings, Source};
use gpui_kit::{ClipboardItem, Context, PathPromptOptions, Task};

use super::{Model, NewKind, NewProfile, RemoteSettings, blocking};

impl Model {
    /// After the profiles changed on disk, whether or not the change succeeded.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.list = self.profiles.list();
        self.publish_config();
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
    pub fn selected_profile_id(&self) -> ProfileId {
        self.profiles.selected_profile_id(&self.settings)
    }

    pub fn selected_profile(&self) -> Option<&Profile> {
        self.profile(self.selected_profile_id())
    }

    /// The profile the core runs, as helperd publishes it; `None` without a process. While a
    /// replacement is checked, still the old process's.
    pub fn running_profile_id(&self) -> Option<ProfileId> {
        self.status()?.profile_id.parse().ok()
    }

    /// The profile the overview's profile card shows: the one the core runs while it is running,
    /// whose data the card shows; otherwise the selected one, which the core is started with.
    pub fn card_profile(&self) -> Option<&Profile> {
        if self.core_state() == Some(CoreState::Running) { self.profile(self.running_profile_id()?) } else { self.selected_profile() }
    }

    /// Whether `id` cannot be removed: the core runs it, or it is selected while a core is up or
    /// on its way.
    pub fn in_use(&self, id: ProfileId) -> bool {
        self.profiles.in_use(id, &self.settings, self.running_profile_id(), self.is_starting_or_running())
    }

    /// Publishes the selected profile's content with the overrides, for helperd to run while a
    /// switch is on.
    fn publish_config(&mut self) {
        match self.profiles.run_config(&self.settings) {
            Ok(run) => self.helper.publish_config(run),
            Err(error) => self.fail("读取配置", error),
        }
    }

    /// Makes `change` to the settings once it is saved; a failed save is shown and changes
    /// nothing. While the settings file could not be read, a change is not saved over it: the
    /// reading error is shown and nothing changes. Whether the settings changed.
    pub(super) fn update_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) -> bool {
        if let Some(error) = self.settings_error.clone() {
            let mut changed = self.settings.clone();
            change(&mut changed);
            if changed != self.settings {
                self.show_error("保存设置", error, cx);
            }
            return false;
        }
        match self.profiles.update_settings(&self.settings, change) {
            Ok(Some(settings)) => {
                self.settings = settings;
                self.publish_config();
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

    /// Picks the profile a switch runs; a running core switches to it.
    pub fn switch_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if self.update_settings(|s| s.selected_profile_id = Some(id), cx) {
            self.refresh_preview(cx);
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
            let answer = super::dialog_answer(paths, cx).await;
            this.update(cx, |m, cx| match answer {
                Ok(Some(paths)) => m.import_paths(paths, cx),
                Ok(None) => {}
                Err(error) => m.show_error("导入", error, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Imports files (picked, or dropped on the window) as local profiles, in order, once they
    /// are read and checked on a background thread; the selected profile stays as it is.
    pub fn import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let read = blocking(move || paths.into_iter().map(|path| (app_state::profiles::read_import(&path), path)).collect::<Vec<_>>());
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |m, cx| {
                let mut imported = Vec::new();
                for (file, path) in read {
                    match file.and_then(|file| m.profiles.import(&file, None)) {
                        Ok(id) => imported.push(id),
                        Err(error) => m.fail(format!("导入 {}", path.display()), error),
                    }
                }
                m.reload(cx);
                for id in imported {
                    m.probe_providers(id, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Creates a profile; a remote one is downloaded first and not created if that fails. The
    /// selected profile stays as it is. Resolves with what went wrong, for the dialog to show.
    pub fn create(&mut self, request: NewProfile, cx: &mut Context<Self>) -> Task<Result<ProfileId, Error>> {
        let name = request.name.trim().to_owned();
        let check = self.download_checker();
        let content = match request.kind {
            NewKind::Default => {
                let name = if name.is_empty() { "新配置".to_owned() } else { name };
                let content = Checked::new(app_state::profiles::DEFAULT_CONFIG.into());
                let result = content.and_then(|content| self.profiles.create(&name, Source::Local, &content)).map_err(Error::from);
                return Task::ready(self.created(result, cx));
            }
            NewKind::File(path) => {
                let read = blocking(move || app_state::profiles::read_import(&path));
                return cx.spawn(async move |this, cx| {
                    let file = read.await?;
                    this.update(cx, |m, cx| {
                        let result = m.profiles.import(&file, Some(&name)).map_err(Error::from);
                        m.created(result, cx)
                    })
                    .map_err(|e| Error::other(e.to_string()))?
                });
            }
            NewKind::Remote(settings) => {
                if let Err(error) = remote::check_url(&settings.url) {
                    return Task::ready(Err(error));
                }
                let url = settings.url.trim().to_owned();
                let fetch = self.downloader.fetch(url.clone(), self.download_proxy(), self.agent_core_version());
                (name, RemoteSettings { url, ..settings }, fetch)
            }
        };
        let (name, settings, fetch) = content;
        cx.spawn(async move |this, cx| {
            let download = fetch.await?;
            let (content, download) = blocking(move || check(download)).await?;
            this.update(cx, |m, cx| {
                // An empty name: the one the response gives, else the host.
                let name = match name.is_empty() {
                    true => download.title.or_else(|| remote::name_from_url(&settings.url)).unwrap_or_else(|| "远程配置".into()),
                    false => name,
                };
                let mut remote = Remote::new(settings.url, settings.auto_update, settings.interval_minutes, format::now_ms());
                remote.subscription = download.subscription;
                let result = m.profiles.create(&name, Source::Remote(remote), &content);
                m.created(result.map_err(Error::from), cx)
            })
            .map_err(|e| Error::other(e.to_string()))?
        })
    }

    fn created(&mut self, result: Result<ProfileId, Error>, cx: &mut Context<Self>) -> Result<ProfileId, Error> {
        let id = result?;
        self.reload(cx);
        self.probe_providers(id, cx);
        cx.notify();
        Ok(id)
    }

    /// Renames a profile and changes its remote settings. A new URL is downloaded first and
    /// nothing changes if that fails. Resolves with what went wrong, for the dialog to show.
    pub fn edit(&mut self, id: ProfileId, name: String, remote: Option<RemoteSettings>, cx: &mut Context<Self>) -> Task<Result<(), Error>> {
        let old = self.profile(id).and_then(Profile::remote).cloned();
        let (Some(old), Some(settings)) = (old, remote) else {
            return Task::ready(self.edited(id, &name, Source::Local, None, cx));
        };
        if let Err(error) = remote::check_url(&settings.url) {
            return Task::ready(Err(error));
        }
        let url = settings.url.trim().to_owned();
        let changed = url != old.url;
        let fetch = changed.then(|| self.downloader.fetch(url.clone(), self.download_proxy(), self.agent_core_version()));
        let source = move |last_updated, subscription| {
            Source::Remote(Remote { subscription, ..Remote::new(url.clone(), settings.auto_update, settings.interval_minutes, last_updated) })
        };
        let Some(fetch) = fetch else {
            return Task::ready(self.edited(id, &name, source(old.last_updated, old.subscription), None, cx));
        };
        let check = self.download_checker();
        cx.spawn(async move |this, cx| {
            let download = fetch.await?;
            let (content, download) = blocking(move || check(download)).await?;
            this.update(cx, |m, cx| {
                m.edited(id, &name, source(format::now_ms(), download.subscription), Some(&content), cx)?;
                m.updates.reset(id);
                cx.notify();
                m.probe_providers(id, cx);
                Ok(())
            })
            .map_err(|e| Error::other(e.to_string()))?
        })
    }

    fn edited(&mut self, id: ProfileId, name: &str, source: Source, download: Option<&Checked>, cx: &mut Context<Self>) -> Result<(), Error> {
        let result = self.profiles.edit(id, name, source, download).map(drop).map_err(Error::from);
        self.reload(cx);
        cx.notify();
        result
    }

    pub fn read_profile(&self, id: ProfileId) -> Result<String, Error> {
        self.profiles.read(id).map_err(Error::from)
    }

    /// Checks and saves a local profile's content; a running core is replaced when it is the
    /// selected one.
    pub fn save_content(&mut self, id: ProfileId, content: String, cx: &mut Context<Self>) -> Task<Result<(), Error>> {
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let content = blocking(move || check(content)).await?;
            this.update(cx, |m, cx| {
                let result = m.profiles.write(id, &content).map_err(Error::from);
                m.reload(cx);
                cx.notify();
                result?;
                m.probe_providers(id, cx);
                Ok(())
            })
            .map_err(|e| Error::other(e.to_string()))?
        })
    }

    /// Checks a profile's content the way a start would: it parses, and the bundled sing-box (when
    /// there is one) accepts it.
    pub(super) fn checker(&self) -> impl FnOnce(String) -> Result<Checked, Error> + Send + 'static {
        let bundled = self.bundled.clone();
        move |content| {
            let content = Checked::content(content)?;
            check_bundled(bundled.as_ref(), &content)?;
            Ok(content)
        }
    }

    /// [`Self::checker`] for a download's text, which it takes out.
    fn download_checker(&self) -> impl FnOnce(remote::Download) -> Result<(Checked, remote::Download), Error> + Send + 'static {
        let check = self.checker();
        move |mut download| Ok((check(std::mem::take(&mut download.text))?, download))
    }

    /// The running core's own proxy, for downloads while its process is up; otherwise the
    /// downloader connects directly.
    fn download_proxy(&self) -> Option<String> {
        self.running_overrides().map(|o| format!("http://127.0.0.1:{}", o.proxy_port))
    }

    /// Downloads a remote profile again. `manual` reports a failure as a toast; an automatic
    /// update only records a failure, shown on its row. The update is cancelled when the profile's
    /// URL changes or the profile is removed. Its content is stored first; the update time and
    /// subscription follow in the index, whose save failure is reported on its own.
    pub fn update_remote(&mut self, id: ProfileId, manual: bool, cx: &mut Context<Self>) {
        let Some(remote) = self.profile(id).and_then(Profile::remote).cloned() else { return };
        if self.updates.is_updating(id) {
            return;
        }
        let fetch = self.downloader.fetch(remote.url, self.download_proxy(), self.agent_core_version());
        let check = self.download_checker();
        let task = cx.spawn(async move |this, cx| {
            let result = async {
                let download = fetch.await?;
                blocking(move || check(download)).await
            }
            .await;
            this.update(cx, |m, cx| {
                let now = format::now_ms();
                let result = result.and_then(|(content, download)| {
                    let changed = m.profiles.store_download(id, &content).map_err(Error::from)?;
                    Ok((changed, download.subscription))
                });
                let recorded = result.as_ref().ok().map(|(_, subscription)| m.profiles.record_download(id, subscription.clone(), now));
                m.reload(cx);
                if let Some(task) = m.updates.finish(id, result.as_ref().err(), now) {
                    task.detach();
                }
                let name = m.profile(id).map(|p| p.name.clone()).unwrap_or_default();
                match result {
                    Ok((changed, _)) => {
                        tracing::info!(name, changed, "updated remote profile");
                        m.probe_providers(id, cx);
                    }
                    Err(error) => {
                        tracing::warn!(name, %error, "updating remote profile");
                        if manual {
                            m.fail(format!("更新 {name}"), error);
                        }
                    }
                }
                if let Some(Err(error)) = recorded {
                    m.fail("保存配置列表", error);
                }
                cx.notify();
            })
            .ok();
        });
        self.updates.start(id, task);
        cx.notify();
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
        let (proxy, core_version) = (self.download_proxy(), self.agent_core_version());
        let probes: Vec<_> = providers
            .into_iter()
            .map(|provider| (provider.tag.clone(), provider.url.clone(), self.downloader.fetch_subscription_info(provider, proxy.clone(), core_version.clone())))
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

    /// Copies a profile into a new local one, right after it; the selected profile stays as it is.
    pub fn duplicate(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        match self.profiles.duplicate(id) {
            Ok(copy) => self.probe_providers(copy, cx),
            Err(error) => self.fail("复制为新配置", error),
        }
        self.reload(cx);
        cx.notify();
    }

    pub fn reorder_profile(&mut self, id: ProfileId, place: ReorderPosition, cx: &mut Context<Self>) {
        if let Err(error) = self.profiles.reorder_profile(id, place) {
            self.fail("移动", error);
        }
        self.reload(cx);
        cx.notify();
    }

    pub fn remove(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if self.in_use(id) {
            return;
        }
        if let Err(error) = self.profiles.remove(id) {
            self.fail("删除", error);
        }
        self.reload(cx);
        cx.notify();
    }

    /// Saves a profile's content, as it is when asked, to a file the user picks. The write runs on
    /// a background thread, one export after another.
    pub fn export(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let (Some(profile), Ok(content)) = (self.profile(id), self.profiles.read(id)) else { return };
        let path = cx.prompt_for_new_path(&paths::downloads(), Some(&format!("{}.json", profile.name)));
        let lock = self.export_lock.clone();
        cx.spawn(async move |this, cx| {
            let path = match super::dialog_answer(path, cx).await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    this.update(cx, |m, cx| m.show_error("导出", error, cx)).ok();
                    return;
                }
            };
            let turn = lock.lock_owned().await;
            let result = blocking(move || {
                let _turn = turn;
                std::fs::write(&path, content)
            })
            .await;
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

    /// Opens a directory in Finder or Explorer.
    pub fn open_dir(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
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

/// Whether the bundled sing-box, when there is one, accepts `content`.
pub(super) fn check_bundled(bundled: Option<&app_state::installer::Bundled>, content: &str) -> Result<(), Error> {
    bundled.map_or(Ok(()), |bundled| bundled.check_config(content))
}
