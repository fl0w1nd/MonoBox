use std::path::PathBuf;
use std::sync::Arc;

use app_state::profiles::backup::{self, Backup, Contents, Outcome, ProfileChoice, SavedBackup, Selection};
use app_state::remote::Updates;
use app_state::{Error, paths};
use gpui_kit::{AppContext, Context, Task};

use super::Model;

impl Model {
    pub fn create_backup(&mut self, contents: Contents, cx: &mut Context<Self>) {
        let name = format!("{}.zip", backup::file_stem());
        let path = cx.prompt_for_new_path(&paths::downloads(), Some(&name));
        cx.spawn(async move |this, cx| {
            let path = match super::dialog_answer(path, cx).await {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    this.update(cx, |m, cx| m.show_error("创建备份", error, cx)).ok();
                    return;
                }
            };
            let Ok(write) = this.update(cx, |m, cx| m.write_backup(path.clone(), contents, cx)) else { return };
            let result = write.await;
            this.update(cx, |m, cx| match result {
                Ok(()) => m.say(format!("备份已保存到 {}", paths::display_path(&path)), cx),
                Err(error) => m.show_error("创建备份", error, cx),
            })
            .ok();
        })
        .detach();
    }

    fn write_backup(&self, path: PathBuf, contents: Contents, cx: &mut Context<Self>) -> Task<Result<(), Error>> {
        let (profiles, core_version) = (self.profiles.clone(), self.agent_core_version());
        cx.background_spawn(async move { profiles.back_up(&path, contents, env!("CARGO_PKG_VERSION"), core_version).map(drop) })
    }

    pub(super) fn back_up_to_downloads(&self, contents: Contents, cx: &mut Context<Self>) -> Task<Result<SavedBackup, Error>> {
        let (profiles, core_version) = (self.profiles.clone(), self.agent_core_version());
        cx.background_spawn(async move { profiles.back_up_into(&paths::downloads(), contents, env!("CARGO_PKG_VERSION"), core_version) })
    }

    pub fn open_backup(&self, path: PathBuf, cx: &mut Context<Self>) -> Task<Result<Backup, Error>> {
        let profiles = self.profiles.clone();
        cx.background_spawn(async move { Backup::open(&path, &profiles) })
    }

    pub fn preview_restore(&self, backup: &Backup, choice: &ProfileChoice) -> Outcome {
        backup.preview(choice, &self.profiles)
    }

    pub fn is_leaving(&self) -> bool {
        self.quitting
    }

    pub fn restore(&mut self, backup: Arc<Backup>, selection: Selection, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.message = None;
        if self.switched_on() && !self.update_settings(|s| (s.system_proxy, s.tun) = (false, false), cx) {
            return;
        }
        self.quitting = true;
        self.auto_run_pending = false;
        self.updates = Updates::default();
        let restorer = self.profiles.begin_restore();
        let stop = self.stop_if_connected();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match stop.await {
                Ok(()) => cx.background_spawn(async move { restorer.restore(&backup, &selection) }).await,
                Err(error) => Err(error),
            };
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(error) => {
                    this.update(cx, |m, cx| {
                        m.quitting = false;
                        m.profiles.abandon_restore();
                        m.show_error("恢复备份", error, cx);
                    })
                    .ok();
                    return;
                }
            };
            tracing::info!(?outcome, "restored a backup");
            let Ok(leave) = this.update(cx, |m, _| m.stop_for_quit()) else { return };
            if let Err(error) = leave.await {
                tracing::error!(%error, "leaving the helper after a restore failed");
            }
            cx.update(crate::restart_app);
        })
        .detach();
    }
}
