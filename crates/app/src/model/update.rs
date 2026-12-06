use std::path::PathBuf;
use std::time::Duration;

use app_state::updater::install::{self, Method};
use app_state::updater::{Asset, Channel, GithubProxy, GithubToken, Manifest, Network, Progress, Source, Updater, Version};
use app_state::{Error, ErrorKind};
use gpui_kit::{Context, Task};
use tokio::sync::watch;

use super::{Model, blocking};

const FIRST_CHECK: Duration = Duration::from_secs(15);
const CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

pub struct AppUpdate {
    updater: Updater,
    pub method: Method,
    check: Option<Task<()>>,
    /// Whether the check in flight was asked for; only those report failures on the page.
    manual: bool,
    pub last_check: Option<Checked>,
    /// A release newer than this app in the current channel.
    pub available: Option<Manifest>,
    /// Where the last check's manifest came from; its download tries that source first.
    source: Source,
    pub download: Download,
    pub installing: bool,
    /// Why taking the downloaded release failed; shown with it, not as a toast under the dialog.
    pub install_error: Option<Error>,
    /// Whether the user put off or ignored the finished download's notice; the next download shows it again.
    put_off: bool,
}

pub struct Checked {
    pub at: i64,
    pub result: Result<Version, Error>,
}

/// What the update dialog shows.
pub enum Shown<'a> {
    Release(&'a Manifest),
    Checking,
    Latest,
    Failed(&'a Error),
}

pub enum Download {
    Idle,
    /// Dropping the tasks cancels the download and removes its partial file.
    Running { _task: Task<()>, _progress_task: Task<()>, progress: watch::Receiver<Progress> },
    Done(PathBuf),
    Failed(Error),
}

impl AppUpdate {
    pub fn new(updater: Updater) -> Self {
        Self {
            updater,
            method: Method::detect(),
            check: None,
            manual: false,
            last_check: None,
            available: None,
            source: Source::default(),
            download: Download::Idle,
            installing: false,
            install_error: None,
            put_off: false,
        }
    }

    pub fn has_keys(&self) -> bool {
        self.updater.has_keys()
    }

    pub fn checking(&self) -> bool {
        self.check.is_some()
    }

    /// This platform's asset of the available release, for how this copy updates.
    pub fn asset(&self) -> Option<&Asset> {
        self.available.as_ref()?.assets.get(app_state::updater::platform())?.get(self.method.role())
    }

    /// A release being downloaded or installed.
    fn busy(&self) -> Option<&Manifest> {
        self.available.as_ref().filter(|_| self.installing || matches!(self.download, Download::Running { .. }))
    }

    /// Nothing covers a download or an install; otherwise a check asked for and its failure
    /// come before the release.
    pub fn shown(&self) -> Shown<'_> {
        if let Some(manifest) = self.busy() {
            return Shown::Release(manifest);
        }
        if self.checking() && self.manual {
            return Shown::Checking;
        }
        match (self.last_check.as_ref().map(|checked| &checked.result), &self.available) {
            (Some(Err(error)), _) => Shown::Failed(error),
            (_, Some(manifest)) => Shown::Release(manifest),
            (Some(Ok(_)), None) => Shown::Latest,
            (None, None) => Shown::Checking,
        }
    }

    /// Whether the dialog has anything to show without starting a check.
    pub fn has_result(&self) -> bool {
        self.available.is_some() || self.checking() || self.last_check.is_some()
    }

    fn has_successful_check(&self) -> bool {
        self.last_check.as_ref().is_some_and(|checked| checked.result.is_ok())
    }

    /// Opening the release itself shows it rather than an earlier check's failure.
    pub fn clear_failed_check(&mut self) {
        if self.available.is_some() && self.last_check.as_ref().is_some_and(|checked| checked.result.is_err()) {
            self.last_check = None;
        }
    }

    /// Returns the downloaded file of a release this result no longer offers.
    fn finish_check(&mut self, result: Result<(Manifest, Source), Error>) -> Option<PathBuf> {
        self.check = None;
        let manual = std::mem::take(&mut self.manual);
        // The install took this release's file and version; a result now would only misreport it.
        if self.installing {
            tracing::info!(ok = result.is_ok(), "update check finished during an install; result dropped");
            return None;
        }
        let at = app_state::format::now_ms();
        match result {
            Ok((manifest, source)) => {
                tracing::info!(version = %manifest.version, channel = manifest.channel.as_str(), ?source, "update check finished");
                self.source = source;
                self.last_check = Some(Checked { at, result: Ok(manifest.version) });
                if manifest.version > Version::current() {
                    let superseded = if self.available.as_ref().is_none_or(|a| a.version != manifest.version) {
                        self.install_error = None;
                        self.drop_download()
                    } else {
                        None
                    };
                    self.available = Some(manifest);
                    superseded
                } else {
                    self.available = None;
                    self.install_error = None;
                    self.drop_download()
                }
            }
            Err(error) => {
                tracing::warn!(%error, manual, "update check failed");
                // A download showed instead of this check; its failure would cover the download
                // once that ends.
                if manual && self.busy().is_none() {
                    self.last_check = Some(Checked { at, result: Err(error) });
                }
                None
            }
        }
    }

    /// Returns the file of a finished download, which nothing takes any more.
    fn drop_download(&mut self) -> Option<PathBuf> {
        match std::mem::replace(&mut self.download, Download::Idle) {
            Download::Done(file) => Some(file),
            _ => None,
        }
    }

    /// The downloaded release, unless the user put off its notice.
    fn downloaded(&self) -> Option<&Manifest> {
        let Download::Done(_) = self.download else { return None };
        self.available.as_ref().filter(|_| !self.put_off)
    }

    /// The finished download's file is gone, so it can only be downloaded again.
    pub fn file_missing(&self) -> bool {
        matches!(self.download, Download::Done(_)) && self.install_error.as_ref().is_some_and(|e| matches!(e.kind(), ErrorKind::FileNotFound))
    }

    fn cancel_download(&mut self) -> bool {
        let running = matches!(self.download, Download::Running { .. });
        if running {
            self.download = Download::Idle;
        }
        running
    }

    fn reset(&mut self) -> Option<PathBuf> {
        self.check = None;
        self.manual = false;
        self.last_check = None;
        self.available = None;
        self.source = Source::default();
        self.install_error = None;
        self.drop_download()
    }
}

impl Model {
    pub(super) fn schedule_update_checks(&mut self, cx: &mut Context<Self>) {
        // Installers and archives from earlier updates; a running installer stays.
        cx.background_executor().spawn(async { install::clear_downloads() }).detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_CHECK).await;
            let mut first_tick = true;
            loop {
                let alive = this.update(cx, |m, cx| {
                    if m.settings.auto_check_updates && (!first_tick || !m.app_update.has_successful_check()) {
                        m.check_update(false, cx);
                    }
                });
                if alive.is_err() {
                    return;
                }
                first_tick = false;
                cx.background_executor().timer(CHECK_INTERVAL).await;
            }
        })
        .detach();
    }

    fn update_network(&self) -> Network {
        Network {
            github_proxy: self.settings.github_proxy.clone(),
            token: self.settings.github_token.clone(),
            token_to_proxy: self.settings.send_token_to_github_proxy,
            core_proxy: self.running_overrides().map(|o| format!("http://127.0.0.1:{}", o.proxy_port)),
        }
    }

    /// A check already in flight is kept; asking for one makes its failure show.
    pub fn check_update(&mut self, manual: bool, cx: &mut Context<Self>) {
        let network = self.update_network();
        let update = &mut self.app_update;
        update.manual |= manual;
        if update.check.is_some() {
            cx.notify();
            return;
        }
        let channel = self.settings.update_channel;
        let check = update.updater.check(channel, network);
        update.check = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            this.update(cx, |m, cx| m.finish_check(result, cx)).ok();
        }));
        cx.notify();
    }

    fn finish_check(&mut self, result: Result<(Manifest, Source), Error>, cx: &mut Context<Self>) {
        let background = !self.app_update.manual && result.is_ok();
        let superseded = self.app_update.finish_check(result);
        self.remove_download(superseded, cx);
        if background {
            self.auto_download(cx);
        }
        cx.notify();
    }

    /// A release a background check found is downloaded unless the user ignored it.
    fn auto_download(&mut self, cx: &mut Context<Self>) {
        let idle = matches!(self.app_update.download, Download::Idle | Download::Failed(_));
        let on = self.settings.auto_check_updates && self.settings.auto_download_updates;
        if on && idle && self.update_notice().is_some() {
            self.download_update(cx);
        }
    }

    /// The finished download, shown until the user puts it off or ignores it.
    pub fn downloaded_notice(&self) -> Option<&Manifest> {
        self.app_update.downloaded()
    }

    pub fn postpone_update(&mut self, cx: &mut Context<Self>) {
        self.app_update.put_off = true;
        cx.notify();
    }

    /// Files saved to the Downloads folder are the user's; a file an install is taking stays
    /// until the next launch clears the folder.
    fn remove_download(&self, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(file) = file else { return };
        if matches!(self.app_update.method, Method::Save(_)) || self.app_update.installing {
            return;
        }
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = std::fs::remove_file(&file) {
                    tracing::info!(path = %file.display(), %error, "removing a superseded update download failed");
                }
            })
            .detach();
    }

    /// The available release, unless the user ignored it or a higher one.
    pub fn update_notice(&self) -> Option<&Manifest> {
        let available = self.app_update.available.as_ref()?;
        let ignored = self.settings.ignored_update_version.as_deref().and_then(|v| v.parse::<Version>().ok());
        ignored.is_none_or(|ignored| available.version > ignored).then_some(available)
    }

    /// Also cancels its download and hides its finished one, which the user may have downloaded
    /// after ignoring it.
    pub fn ignore_update(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.app_update.available.as_ref().map(|a| a.version.to_string()) else { return };
        if self.update_settings(|s| s.ignored_update_version = Some(version), cx) {
            self.app_update.cancel_download();
        }
        if self.update_notice().is_none() {
            self.app_update.put_off = true;
            cx.notify();
        }
    }

    pub fn set_auto_check_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.auto_check_updates = on, cx);
    }

    pub fn set_auto_download_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.auto_download_updates = on, cx);
    }

    /// Drops what the old channel found, including a download in progress.
    pub fn set_update_channel(&mut self, channel: Channel, cx: &mut Context<Self>) {
        if self.update_settings(|s| s.update_channel = channel, cx) {
            let dropped = self.app_update.reset();
            self.remove_download(dropped, cx);
            cx.notify();
        }
    }

    pub fn set_github_proxy(&mut self, proxy: GithubProxy, cx: &mut Context<Self>) {
        if self.update_settings(|s| s.github_proxy = proxy, cx) {
            self.network_changed(cx);
        }
    }

    pub fn set_github_token(&mut self, token: GithubToken, cx: &mut Context<Self>) {
        if self.update_settings(|s| s.github_token = token, cx) {
            self.network_changed(cx);
        }
    }

    pub fn set_send_token_to_github_proxy(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.update_settings(|s| s.send_token_to_github_proxy = on, cx) {
            self.network_changed(cx);
        }
    }

    /// Requests in flight keep the settings they started with, which may send the token where
    /// it no longer goes: a check starts over and a download is cancelled.
    fn network_changed(&mut self, cx: &mut Context<Self>) {
        let update = &mut self.app_update;
        update.cancel_download();
        if update.check.take().is_some() {
            let manual = std::mem::take(&mut update.manual);
            self.check_update(manual, cx);
        }
        cx.notify();
    }

    pub fn download_update(&mut self, cx: &mut Context<Self>) {
        let network = self.update_network();
        let update = &mut self.app_update;
        if matches!(update.download, Download::Running { .. }) || update.installing {
            return;
        }
        let Some(version) = update.available.as_ref().map(|a| a.version) else { return };
        let Some(asset) = update.asset().cloned() else { return };
        update.install_error = None;
        update.put_off = false;
        let dir = update.method.download_dir();
        let (progress, watched) = watch::channel(Progress { downloaded: 0, total: asset.size, rate: 0 });
        let download = update.updater.download(asset, version, update.source, network, dir, progress);
        let task = cx.spawn(async move |this, cx| {
            let result = download.await;
            this.update(cx, |m, cx| {
                m.app_update.download = match result {
                    Ok(path) => Download::Done(path),
                    Err(error) => {
                        tracing::warn!(%error, "update download failed");
                        Download::Failed(error)
                    }
                };
                cx.notify();
            })
            .ok();
        });
        let mut changes = watched.clone();
        let progress_task = cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        update.download = Download::Running { _task: task, _progress_task: progress_task, progress: watched };
        cx.notify();
    }

    pub fn redownload_update(&mut self, cx: &mut Context<Self>) {
        if self.app_update.file_missing() {
            self.app_update.download = Download::Idle;
            self.download_update(cx);
        }
    }

    pub fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if self.app_update.cancel_download() {
            cx.notify();
        }
    }

    /// Takes the downloaded release: Windows runs the installer once the quit contract held,
    /// macOS swaps the bundle and starts it once this process exits, and a saved archive is
    /// shown in its folder.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let Download::Done(file) = &self.app_update.download else { return };
        let file = file.clone();
        self.app_update.install_error = None;
        cx.notify();
        if let Err(error) = std::fs::metadata(&file) {
            return self.install_failed(Error::io(&file, &error), cx);
        }
        match self.app_update.method.clone() {
            Method::Save(_) => {
                if let Err(error) = app_state::paths::reveal(&file) {
                    self.install_failed(Error::io(&file, &error), cx);
                }
            }
            #[cfg(windows)]
            Method::Installer => self.run_installer(file, cx),
            #[cfg(target_os = "macos")]
            Method::Replace(app) => self.replace_app(app, file, cx),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    fn install_failed(&mut self, error: Error, cx: &mut Context<Self>) {
        tracing::warn!(%error, "taking the update failed");
        self.app_update.install_error = Some(error);
        cx.notify();
    }

    #[cfg(windows)]
    fn run_installer(&mut self, installer: PathBuf, cx: &mut Context<Self>) {
        if self.app_update.installing || self.quitting {
            return;
        }
        self.app_update.installing = true;
        self.quitting = true;
        self.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let error = match blocking(move || install::Installer::create(&installer)).await {
                Err(error) => error,
                Ok(installer) => {
                    // Requested as soon as it is called, so only once the installer exists.
                    let Ok(stop) = this.update(cx, |m, _| m.stop_for_quit()) else { return };
                    match stop.await {
                        Err(error) => error,
                        // Quitting cannot be undone from here, so the app exits either way.
                        Ok(()) => {
                            if let Err(error) = installer.resume() {
                                tracing::error!(%error, "starting the installer failed");
                            }
                            cx.update(crate::quit_app);
                            return;
                        }
                    }
                }
            };
            this.update(cx, |m, cx| {
                m.quitting = false;
                m.app_update.installing = false;
                m.install_failed(error, cx);
            })
            .ok();
        })
        .detach();
    }

    #[cfg(target_os = "macos")]
    fn replace_app(&mut self, app: PathBuf, archive: PathBuf, cx: &mut Context<Self>) {
        let Some(version) = self.app_update.available.as_ref().map(|a| a.version) else { return };
        if self.app_update.installing || self.quitting {
            return;
        }
        // Quitting meanwhile would stop the core and could end the process during the swap.
        self.app_update.installing = true;
        self.quitting = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = blocking(move || {
                let relauncher = install::Relauncher::start(&app)?;
                install::replace(&app, &archive, version)?;
                if let Err(error) = std::fs::remove_file(&archive) {
                    tracing::info!(path = %archive.display(), %error, "removing the update archive failed");
                }
                Ok::<_, Error>(relauncher)
            })
            .await;
            this.update(cx, |m, cx| match result {
                // The core keeps running; the new app connects to it.
                Ok(relauncher) => {
                    relauncher.release();
                    crate::quit_app(cx);
                }
                Err(error) => {
                    m.quitting = false;
                    m.app_update.installing = false;
                    m.install_failed(error, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;

    fn manifest(version: &str) -> Manifest {
        Manifest {
            version: version.parse().unwrap(),
            channel: Channel::Stable,
            pub_date: "2026-12-01T00:00:00Z".into(),
            release_url: String::new(),
            notes: String::new(),
            core_version: String::new(),
            assets: BTreeMap::new(),
        }
    }

    fn found(version: &str) -> (Manifest, Source) {
        (manifest(version), Source::Github)
    }

    fn failure() -> Error {
        Error::from(ErrorKind::SignatureInvalid)
    }

    fn running() -> Download {
        let (_, progress) = watch::channel(Progress { downloaded: 0, total: 1, rate: 0 });
        Download::Running { _task: Task::ready(()), _progress_task: Task::ready(()), progress }
    }

    fn start_check(update: &mut AppUpdate, manual: bool) {
        update.check = Some(Task::ready(()));
        update.manual = manual;
    }

    fn shows_release(update: &AppUpdate, version: &str) -> bool {
        matches!(update.shown(), Shown::Release(m) if m.version == version.parse().unwrap())
    }

    fn with_update(test: impl FnOnce(&mut AppUpdate)) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        test(&mut AppUpdate::new(Updater::new(runtime.handle())));
    }

    #[test]
    fn without_a_result_nothing_opens_and_a_check_shows() {
        with_update(|update| {
            assert!(!update.has_result());
            start_check(update, true);
            assert!(update.has_result());
            assert!(matches!(update.shown(), Shown::Checking));
            update.finish_check(Ok(found(&Version::current().to_string())));
            assert!(matches!(update.shown(), Shown::Latest));
            // A background check does not take the result away.
            start_check(update, false);
            assert!(matches!(update.shown(), Shown::Latest));
            update.finish_check(Err(failure()));
            assert!(matches!(update.shown(), Shown::Latest));
            start_check(update, true);
            assert!(matches!(update.shown(), Shown::Checking));
        });
    }

    #[test]
    fn a_successful_result_skips_the_first_automatic_check() {
        with_update(|update| {
            start_check(update, true);
            update.finish_check(Ok(found(&Version::current().to_string())));
            assert!(update.has_successful_check());
        });
    }

    #[test]
    fn the_first_automatic_check_is_due_without_a_successful_result() {
        with_update(|update| {
            assert!(!update.has_successful_check());

            start_check(update, true);
            update.finish_check(Err(failure()));
            assert!(!update.has_successful_check());
        });
    }

    #[test]
    fn a_check_asked_for_shows_over_an_idle_release_and_opening_the_release_clears_its_failure() {
        with_update(|update| {
            update.available = Some(manifest("99.0.0"));
            start_check(update, false);
            assert!(shows_release(update, "99.0.0"));
            start_check(update, true);
            assert!(matches!(update.shown(), Shown::Checking));
            update.finish_check(Err(failure()));
            assert!(matches!(update.shown(), Shown::Failed(_)));
            update.clear_failed_check();
            assert!(shows_release(update, "99.0.0"));
        });
    }

    #[test]
    fn a_failure_without_a_release_stays_when_the_release_is_not_there_to_open() {
        with_update(|update| {
            start_check(update, true);
            update.finish_check(Err(failure()));
            update.clear_failed_check();
            assert!(matches!(update.shown(), Shown::Failed(_)));
            // A retry shows the check, not the failure before it.
            start_check(update, true);
            assert!(matches!(update.shown(), Shown::Checking));
        });
    }

    #[test]
    fn a_download_or_an_install_stays_on_show_through_a_check_asked_for() {
        with_update(|update| {
            update.available = Some(manifest("99.0.0"));
            update.download = running();
            start_check(update, true);
            assert!(shows_release(update, "99.0.0"));
            // The failure of a check the download hid does not cover the download once it ends.
            update.finish_check(Err(failure()));
            update.download = Download::Done(PathBuf::from("update.tar.gz"));
            assert!(shows_release(update, "99.0.0"));

            update.installing = true;
            start_check(update, true);
            assert!(shows_release(update, "99.0.0"));
        });
    }

    #[test]
    fn a_check_that_ends_during_an_install_changes_nothing() {
        with_update(|update| {
            update.available = Some(manifest("99.0.0"));
            update.download = Download::Done(PathBuf::from("update.tar.gz"));
            update.install_error = Some(failure());
            update.installing = true;
            for result in [Ok(found("100.0.0")), Ok(found(&Version::current().to_string())), Err(failure())] {
                start_check(update, true);
                update.finish_check(result);
                assert!(!update.checking() && !update.manual);
                assert!(update.last_check.is_none());
                assert!(update.available.as_ref().is_some_and(|a| a.version == "99.0.0".parse().unwrap()));
                assert!(matches!(update.download, Download::Done(_)));
                assert!(update.install_error.is_some());
            }
        });
    }

    #[test]
    fn another_release_drops_the_download_and_its_install_error_and_the_same_one_keeps_them() {
        with_update(|update| {
            update.available = Some(manifest("99.0.0"));
            update.download = Download::Done(PathBuf::from("update.tar.gz"));
            update.install_error = Some(failure());
            update.finish_check(Ok(found("99.0.0")));
            assert!(matches!(update.download, Download::Done(_)) && update.install_error.is_some());
            update.finish_check(Ok(found("100.0.0")));
            assert!(matches!(update.download, Download::Idle) && update.install_error.is_none());
            assert!(shows_release(update, "100.0.0"));

            update.download = running();
            update.install_error = Some(failure());
            update.finish_check(Ok(found(&Version::current().to_string())));
            assert!(update.available.is_none() && matches!(update.download, Download::Idle) && update.install_error.is_none());
            assert!(matches!(update.shown(), Shown::Latest));
        });
    }

    #[test]
    fn a_finished_download_of_a_release_no_longer_offered_is_returned_for_removal() {
        with_update(|update| {
            let file = PathBuf::from("MonoBox-99.0.0.tar.gz");
            update.available = Some(manifest("99.0.0"));
            update.download = Download::Done(file.clone());
            assert_eq!(update.finish_check(Ok(found("99.0.0"))), None);
            assert_eq!(update.finish_check(Err(failure())), None);
            assert!(matches!(&update.download, Download::Done(f) if *f == file));
            assert_eq!(update.finish_check(Ok(found("100.0.0"))), Some(file.clone()));

            // A running download removes its own partial file.
            update.download = running();
            assert_eq!(update.finish_check(Ok(found("101.0.0"))), None);

            update.download = Download::Done(file.clone());
            assert_eq!(update.finish_check(Ok(found(&Version::current().to_string()))), Some(file.clone()));

            update.available = Some(manifest("99.0.0"));
            update.download = Download::Done(file.clone());
            assert_eq!(update.reset(), Some(file));
            assert!(matches!(update.download, Download::Idle));
        });
    }

    #[test]
    fn only_a_finished_download_not_put_off_is_announced() {
        with_update(|update| {
            update.available = Some(manifest("99.0.0"));
            assert!(update.downloaded().is_none());
            update.download = running();
            assert!(update.downloaded().is_none());
            update.download = Download::Done(PathBuf::from("MonoBox-99.0.0.tar.gz"));
            assert!(update.downloaded().is_some_and(|a| a.version == "99.0.0".parse().unwrap()));
            update.put_off = true;
            assert!(update.downloaded().is_none());
        });
    }

    #[test]
    fn only_a_finished_download_whose_file_is_gone_is_to_be_downloaded_again() {
        with_update(|update| {
            update.install_error = Some(Error::io(Path::new("MonoBox-99.0.0.tar.gz"), &std::io::Error::from(std::io::ErrorKind::NotFound)));
            assert!(!update.file_missing());
            update.download = Download::Done(PathBuf::from("MonoBox-99.0.0.tar.gz"));
            assert!(update.file_missing());
            update.install_error = Some(failure());
            assert!(!update.file_missing());
            update.install_error = None;
            assert!(!update.file_missing());
        });
    }

    #[test]
    fn cancelling_stops_only_a_running_download() {
        with_update(|update| {
            assert!(!update.cancel_download());
            update.download = Download::Done(PathBuf::from("update.tar.gz"));
            assert!(!update.cancel_download() && matches!(update.download, Download::Done(_)));
            update.download = running();
            assert!(update.cancel_download() && matches!(update.download, Download::Idle));
        });
    }

    #[test]
    fn a_download_starts_from_where_the_last_check_found_its_manifest() {
        with_update(|update| {
            assert_eq!(update.source, Source::Github);
            update.finish_check(Ok((manifest("99.0.0"), Source::Mirror)));
            assert_eq!(update.source, Source::Mirror);
            // A failed check keeps the source of the release still shown.
            update.finish_check(Err(failure()));
            assert_eq!(update.source, Source::Mirror);
            update.finish_check(Ok(found("99.0.0")));
            assert_eq!(update.source, Source::Github);
            update.finish_check(Ok((manifest("99.0.0"), Source::Mirror)));
            update.reset();
            assert_eq!(update.source, Source::Github);
        });
    }
}
