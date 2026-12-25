use std::path::PathBuf;
use std::time::Duration;

use app_state::agent::Key;
use app_state::{Error, ErrorKind, format, paths, profiles, remote};
use helper_api::proto::CoreState;
use app_state::profiles::{Applied, Checked, DEFAULT_ID, Edit, Fetched, Profile, ProfileId, RemoteSettings, ReorderPosition, Remote, Settings, Source, Updated};
use gpui_kit::{ClipboardItem, Context, PathPromptOptions, Task};
use tokio::sync::oneshot;

use super::{Model, NewKind, NewProfile, blocking};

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

    pub(super) fn listed(&self, id: ProfileId) -> Result<&Profile, Error> {
        self.profile(id).ok_or_else(|| profiles::Error::NotFound(id).into())
    }

    pub fn selected_profile_id(&self) -> ProfileId {
        self.profiles.selected_profile_id(&self.settings)
    }

    pub fn selected_profile(&self) -> Option<&Profile> {
        self.profile(self.selected_profile_id())
    }

    pub fn running_profile_id(&self) -> Option<ProfileId> {
        self.status()?.profile_id.parse().ok()
    }

    pub fn card_profile(&self) -> Option<&Profile> {
        if self.core_state() == Some(CoreState::Running) { self.profile(self.running_profile_id()?) } else { self.selected_profile() }
    }

    pub fn in_use(&self, id: ProfileId) -> bool {
        self.profiles.in_use(id, &self.settings, self.running_profile_id(), self.is_starting_or_running())
    }

    pub(super) fn update_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) -> bool {
        match self.change_settings(change, cx) {
            Ok(applied) => applied.changed,
            Err(error) => {
                self.show_error(super::helper::SAVE_SETTINGS, error, cx);
                false
            }
        }
    }

    pub(super) fn change_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) -> Result<Applied, Error> {
        let mut settings = self.settings.clone();
        change(&mut settings);
        self.save_settings(settings, cx)
    }

    pub(super) fn save_settings(&mut self, settings: Settings, cx: &mut Context<Self>) -> Result<Applied, Error> {
        if settings == self.settings {
            return Ok(Applied::default());
        }
        if let Some(error) = &self.settings_error {
            return Err(error.clone());
        }
        self.profiles.save_settings(&settings)?;
        let runs = settings.selected_profile_id != self.settings.selected_profile_id || settings.overrides != self.settings.overrides;
        self.settings = settings;
        self.agent.apply(&self.settings.agent);
        self.follow_system_proxy_switch();
        let restart_requested = runs && self.restart_core(cx);
        cx.notify();
        Ok(Applied { changed: true, restart_requested })
    }

    pub(super) fn follow_system_proxy_switch(&self) {
        #[cfg(windows)]
        self.helper.follow_system_proxy_switch(self.settings.system_proxy);
    }

    pub(super) fn fill_empty_secrets(&mut self, cx: &mut Context<Self>) {
        if self.settings_error.is_some() {
            return;
        }
        self.update_settings(
            |s| {
                if s.overrides.api.secret.is_empty() {
                    s.overrides.api.secret = app_state::profiles::new_secret();
                }
                if s.agent.key.is_empty() {
                    s.agent.key = Key::random();
                }
            },
            cx,
        );
    }

    pub fn reset_settings(&mut self, cx: &mut Context<Self>) {
        match self.profiles.reset_settings() {
            Ok(settings) => {
                self.settings = settings;
                self.settings_error = None;
                self.follow_system_proxy_switch();
                self.fill_empty_secrets(cx);
                cx.notify();
            }
            Err(error) => self.show_error("重置设置", error, cx),
        }
    }

    pub fn reveal_settings(&mut self, cx: &mut Context<Self>) {
        let path = self.profiles.settings_path();
        match paths::reveal(&path) {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => self.show_error(format!("打开 {}", path.display()), error, cx),
        }
    }

    pub fn switch_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if let Err(error) = self.select_profile(id, cx) {
            self.show_error(super::helper::SAVE_SETTINGS, error, cx);
        }
    }

    pub(super) fn select_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) -> Result<Applied, Error> {
        self.listed(id)?;
        if id == self.selected_profile_id() {
            return Ok(Applied::default());
        }
        let applied = self.change_settings(|s| s.selected_profile_id = Some(id), cx)?;
        self.refresh_preview(cx);
        Ok(applied)
    }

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

    pub fn create(&mut self, request: NewProfile, cx: &mut Context<Self>) -> Task<Result<ProfileId, Error>> {
        let name = request.name.trim().to_owned();
        let check = self.checker.clone();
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
            let (content, download) = check.download(download).await?;
            this.update(cx, |m, cx| {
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

    pub(super) fn replaced_url(&self, id: ProfileId, edit: &Edit) -> Option<String> {
        let current = &self.profile(id)?.remote()?.url;
        edit.url.as_ref().is_some_and(|url| url != current).then(|| current.clone())
    }

    pub fn edit(&mut self, id: ProfileId, edit: Edit, cx: &mut Context<Self>) -> Task<Result<Applied, Error>> {
        let (Some(replaced), Some(url)) = (self.replaced_url(id, &edit), edit.url.clone()) else {
            return Task::ready(self.edited(id, &edit, None, cx));
        };
        if let Err(error) = remote::check_url(&url) {
            return Task::ready(Err(error));
        }
        let fetch = self.downloader.fetch(url, self.download_proxy(), self.agent_core_version());
        let check = self.checker.clone();
        cx.spawn(async move |this, cx| {
            let download = fetch.await?;
            let (content, download) = check.download(download).await?;
            this.update(cx, |m, cx| {
                if m.listed(id)?.remote().is_none_or(|remote| remote.url != replaced) {
                    return Err(ErrorKind::ProfileChanged.into());
                }
                let fetched = Fetched { content, subscription: download.subscription, at: format::now_ms() };
                let applied = m.edited(id, &edit, Some(&fetched), cx)?;
                m.updates.reset(id);
                m.probe_providers(id, cx);
                Ok(applied)
            })
            .map_err(|e| Error::other(e.to_string()))?
        })
    }

    fn edited(&mut self, id: ProfileId, edit: &Edit, fetched: Option<&Fetched>, cx: &mut Context<Self>) -> Result<Applied, Error> {
        let result = self.profiles.edit(id, edit, fetched).map_err(Error::from);
        self.reload(cx);
        cx.notify();
        Ok(self.content_changed(id, result?, cx))
    }

    fn content_changed(&mut self, id: ProfileId, changed: bool, cx: &mut Context<Self>) -> Applied {
        let restart_requested = changed && id == self.selected_profile_id() && self.restart_core(cx);
        Applied { changed, restart_requested }
    }

    pub fn read_profile(&self, id: ProfileId) -> Result<String, Error> {
        self.profiles.read(id).map_err(Error::from)
    }

    pub fn save_content(&mut self, id: ProfileId, content: String, cx: &mut Context<Self>) -> Task<Result<Applied, Error>> {
        if let Err(error) = self.profiles.ensure_local(id) {
            return Task::ready(Err(error.into()));
        }
        let check = self.checker.clone();
        cx.spawn(async move |this, cx| {
            let content = check.content(content).await?;
            this.update(cx, |m, cx| {
                let result = m.profiles.write(id, &content).map_err(Error::from);
                m.reload(cx);
                cx.notify();
                let applied = m.content_changed(id, result?, cx);
                m.probe_providers(id, cx);
                Ok(applied)
            })
            .map_err(|e| Error::other(e.to_string()))?
        })
    }

    fn download_proxy(&self) -> Option<String> {
        self.running_overrides().map(|o| format!("http://127.0.0.1:{}", o.proxy_port))
    }

    pub fn update_remote(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let Ok(updated) = self.start_update(id, cx) else { return };
        cx.spawn(async move |this, cx| {
            let Ok(Err(error)) = updated.await else { return };
            this.update(cx, |m, cx| {
                let name = m.profile(id).map(|p| p.name.clone()).unwrap_or_default();
                m.show_error(format!("更新 {name}"), error, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn start_update(&mut self, id: ProfileId, cx: &mut Context<Self>) -> Result<oneshot::Receiver<Result<Updated, Error>>, Error> {
        let url = self.listed(id)?.remote().ok_or(ErrorKind::LocalProfile)?.url.clone();
        if self.profiles.is_restoring() {
            return Err(ErrorKind::Restoring.into());
        }
        if self.updates.is_updating(id) {
            return Err(ErrorKind::ProfileUpdating.into());
        }
        let fetch = self.downloader.fetch(url, self.download_proxy(), self.agent_core_version());
        let check = self.checker.clone();
        let (reply, updated) = oneshot::channel();
        let task = cx.spawn(async move |this, cx| {
            let result = async {
                let download = fetch.await?;
                check.download(download).await
            }
            .await;
            this.update(cx, |m, cx| {
                let now = format::now_ms();
                let result = result.and_then(|(content, download)| {
                    let changed = m.profiles.store_download(id, &content).map_err(Error::from)?;
                    Ok((changed, m.profiles.record_download(id, download.subscription, now).err().map(Error::from)))
                });
                m.reload(cx);
                if let Some(task) = m.updates.finish(id, result.as_ref().err(), now) {
                    task.detach();
                }
                let name = m.profile(id).map(|p| p.name.clone()).unwrap_or_default();
                let result = match result {
                    Ok((changed, unrecorded)) => {
                        tracing::info!(name, changed, "updated remote profile");
                        let applied = m.content_changed(id, changed, cx);
                        m.probe_providers(id, cx);
                        let warning = unrecorded.as_ref().map(|error| format!("the update time and the subscription info were not saved: {error}"));
                        if let Some(error) = unrecorded {
                            m.fail("保存配置列表", error);
                        }
                        Ok(Updated { applied, warning })
                    }
                    Err(error) => {
                        tracing::warn!(name, %error, "updating remote profile");
                        Err(error)
                    }
                };
                cx.notify();
                let _ = reply.send(result);
            })
            .ok();
        });
        self.updates.start(id, task);
        cx.notify();
        Ok(updated)
    }

    pub fn update_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.list.iter().filter(|p| p.remote().is_some()).map(|p| p.id).collect();
        for id in ids {
            self.update_remote(id, cx);
        }
    }

    pub(super) fn schedule_updates(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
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
                        drop(m.start_update(id, cx));
                    }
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

    pub(super) fn probe_providers(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let round = self.provider_usages.start(id);
        let profiles = self.profiles.clone();
        let read = blocking(move || profiles.read(id).ok().and_then(|text| remote::remote_providers(&text).ok()).unwrap_or_default());
        cx.spawn(async move |this, cx| {
            let providers = read.await;
            let probes = this.update(cx, |m, cx| {
                if !m.provider_usages.read(id, round, &providers) {
                    return None;
                }
                cx.notify();
                let (proxy, core_version) = (m.download_proxy(), m.agent_core_version());
                Some(
                    providers
                        .into_iter()
                        .map(|provider| (provider.tag.clone(), provider.url.clone(), m.downloader.fetch_subscription_info(provider, proxy.clone(), core_version.clone())))
                        .collect::<Vec<_>>(),
                )
            });
            let Ok(Some(probes)) = probes else { return };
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

    pub fn duplicate(&mut self, id: ProfileId, cx: &mut Context<Self>) -> Result<ProfileId, Error> {
        let result = self.profiles.duplicate(id).map_err(Error::from);
        self.created(result, cx)
    }

    pub fn reorder_profile(&mut self, id: ProfileId, place: ReorderPosition, cx: &mut Context<Self>) {
        if let Err(error) = self.profiles.reorder_profile(id, place) {
            self.fail("移动", error);
        }
        self.reload(cx);
        cx.notify();
    }

    pub fn remove(&mut self, id: ProfileId, cx: &mut Context<Self>) -> Result<(), Error> {
        if self.in_use(id) {
            return Err(ErrorKind::ProfileInUse.into());
        }
        let result = self.profiles.remove(id);
        self.reload(cx);
        cx.notify();
        result.map_err(Error::from)
    }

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
    }

    pub fn open_dir(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
        match paths::open(&dir) {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => {
                self.fail(format!("打开 {}", dir.display()), error);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests;
